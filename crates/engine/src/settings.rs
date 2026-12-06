//! The app's own settings, kept in `<data_dir>/settings.json` as
//! `{"forceSoftware": bool}` and the limits of this device beside it
//! (`maxMegapixels`, `imageMinutes`, `videoHours`, `quietMinutes`,
//! `gpuFailures`: each a whole number, or absent for no limit), and the
//! folders of one's own copy of the tools (`ffmpegDir`, `vipsDir`: each an
//! absolute path, or absent for the app's own download), and the folder of
//! the scratch disk (`scratchDir`: an absolute path, or absent for the data
//! folder itself), and the drives this app has found (`drives`: each store's
//! location id to the folder found, an absolute path). Nothing secret is ever
//! kept there: the key is in the system's credential store, and a drive's
//! proof is read from its marker each time it is sent.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use uuid::Uuid;

const FILE: &str = "settings.json";
/// Written whole first, then renamed over `FILE`.
const NEW_FILE: &str = "settings.json.new";

/// The largest value of a limit; the smallest is 1.
pub const MAX_LIMIT: u32 = 1_000_000;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    /// Always encode a video in software, even with a GPU encoder found.
    pub force_software: bool,
    #[serde(flatten)]
    pub limits: Limits,
    /// The folder of one's own FFmpeg (`ffmpeg.exe` and `ffprobe.exe`), or
    /// `None` for the app's own download.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ffmpeg_dir: Option<PathBuf>,
    /// The folder of one's own libvips (`vips.exe` and `vipsheader.exe`), or
    /// `None` for the app's own download.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vips_dir: Option<PathBuf>,
    /// The folder chosen for the large working files (the originals
    /// downloaded and the job's work folder), or `None` for the data folder
    /// itself. The app works in a folder of its own inside it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scratch_dir: Option<PathBuf>,
    /// The folder of each drive this app found, by the store's location id:
    /// found by the search or chosen in the picker, and kept while the drive
    /// is away, so that it is read again when it comes back.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub drives: BTreeMap<Uuid, PathBuf>,
}

/// The limits of this device, as the person set them: each a whole number
/// from 1 to `MAX_LIMIT`, or `None` for no limit, which is what a fresh
/// install has. No limit is built into the app.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Limits {
    /// A picture of more megapixels (width times height, as stored, over a
    /// million) is refused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_megapixels: Option<u32>,
    /// The longest one run of an image tool may take, a header read included.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_minutes: Option<u32>,
    /// The longest one video encode may take (the GPU's run and the
    /// software's each), and each probe of a video.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video_hours: Option<u32>,
    /// An encode whose progress has not moved for this long is ended.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quiet_minutes: Option<u32>,
    /// After this many GPU encodes in a row that had to be made again in
    /// software, the GPU is left alone until the app starts again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_failures: Option<u32>,
}

impl Limits {
    /// Whether each value set is a whole number from 1 to `MAX_LIMIT`.
    pub fn valid(&self) -> bool {
        [
            self.max_megapixels,
            self.image_minutes,
            self.video_hours,
            self.quiet_minutes,
            self.gpu_failures,
        ]
        .into_iter()
        .flatten()
        .all(|n| (1..=MAX_LIMIT).contains(&n))
    }
}

/// What one job works to, read once as it starts; `None` adds no bound at
/// all. The app makes it from the `Limits` of the device; tests set
/// fractions of a second.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct JobLimits {
    /// The most pixels of a picture, as stored.
    pub max_pixels: Option<u64>,
    /// One run of an image tool: each header read and each encode.
    pub image_tool: Option<Duration>,
    /// One run of ffprobe: the probe of the original and the check of the result.
    pub video_probe: Option<Duration>,
    /// One encode of a video, on the GPU or in software.
    pub video_encode: Option<Duration>,
    /// How long an encode may go without its progress moving.
    pub quiet: Option<Duration>,
}

impl JobLimits {
    pub const NONE: JobLimits = JobLimits {
        max_pixels: None,
        image_tool: None,
        video_probe: None,
        video_encode: None,
        quiet: None,
    };
}

impl From<&Limits> for JobLimits {
    fn from(limits: &Limits) -> JobLimits {
        let minutes = |n: u32| Duration::from_secs(u64::from(n) * 60);
        let hours = limits.video_hours.map(|n| minutes(n) * 60);
        JobLimits {
            max_pixels: limits.max_megapixels.map(|n| u64::from(n) * 1_000_000),
            image_tool: limits.image_minutes.map(minutes),
            video_probe: hours,
            video_encode: hours,
            quiet: limits.quiet_minutes.map(minutes),
        }
    }
}

/// The settings kept in `data_dir`. A missing file, one that cannot be read
/// or one that is not a JSON object is the default. Each key is read on its
/// own: a missing key, or one whose value is not what it should be, is the
/// default for that key alone (for a limit, a value that is not a whole
/// number from 1 to `MAX_LIMIT` is no limit; for a folder, a value that is not
/// a string, an empty one or a relative path is the app's own, or the data
/// folder for the scratch disk). The file is
/// left as it is.
pub fn load(data_dir: &Path) -> Settings {
    let Some(Value::Object(kept)) = std::fs::read(data_dir.join(FILE))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
    else {
        return Settings::default();
    };
    Settings {
        force_software: kept
            .get("forceSoftware")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        limits: Limits {
            max_megapixels: limit(&kept, "maxMegapixels"),
            image_minutes: limit(&kept, "imageMinutes"),
            video_hours: limit(&kept, "videoHours"),
            quiet_minutes: limit(&kept, "quietMinutes"),
            gpu_failures: limit(&kept, "gpuFailures"),
        },
        ffmpeg_dir: folder(&kept, "ffmpegDir"),
        vips_dir: folder(&kept, "vipsDir"),
        scratch_dir: folder(&kept, "scratchDir"),
        drives: drives(&kept),
    }
}

/// The drives kept: each entry whose key is a location id and whose value is
/// an absolute path; any other entry is left out.
fn drives(kept: &Map<String, Value>) -> BTreeMap<Uuid, PathBuf> {
    let Some(Value::Object(drives)) = kept.get("drives") else {
        return BTreeMap::new();
    };
    drives
        .iter()
        .filter_map(|(id, path)| {
            let id = Uuid::parse_str(id).ok()?;
            let path = PathBuf::from(path.as_str()?);
            path.is_absolute().then_some((id, path))
        })
        .collect()
}

/// The folder kept under `key`: an absolute path, else none (a relative one
/// would depend on where the app was started).
fn folder(kept: &Map<String, Value>, key: &str) -> Option<PathBuf> {
    kept.get(key)
        .and_then(Value::as_str)
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
}

/// The limit kept under `key`: a whole number from 1 to `MAX_LIMIT`, else none.
fn limit(kept: &Map<String, Value>, key: &str) -> Option<u32> {
    kept.get(key)
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n).ok())
        .filter(|n| (1..=MAX_LIMIT).contains(n))
}

/// Held by each `update`: the app's commands and the engine's finder change
/// the same file from different tasks, and neither may lose the other's change.
static CHANGES: Mutex<()> = Mutex::new(());

/// Loads the settings, changes them and saves them, one change at a time in
/// this process; answers what was saved. Nothing is changed when the save fails.
pub fn update(data_dir: &Path, change: impl FnOnce(&mut Settings)) -> std::io::Result<Settings> {
    let _turn = CHANGES.lock().unwrap_or_else(|e| e.into_inner());
    let mut kept = load(data_dir);
    change(&mut kept);
    save(data_dir, &kept)?;
    Ok(kept)
}

/// Keeps `settings` in `data_dir`, made if missing: written to a file of its
/// own and renamed over the kept one, so a crash never leaves half a file.
pub fn save(data_dir: &Path, settings: &Settings) -> std::io::Result<()> {
    std::fs::create_dir_all(data_dir)?;
    let json = serde_json::to_vec(settings).map_err(std::io::Error::other)?;
    let new = data_dir.join(NEW_FILE);
    let written = (|| {
        let mut file = std::fs::File::create(&new)?;
        std::io::Write::write_all(&mut file, &json)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&new, data_dir.join(FILE))
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&new);
    }
    written
}
