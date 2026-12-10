//! What kind of original a picture job is given, and how a HEIC is told
//! apart and decoded. The rule is the contract's, the same in the server and
//! the web client: a name whose extension is a RAW's is `Raw`, whatever its
//! type; otherwise a `video/…` type is `Video` and an `image/…` type `Image`.

use std::ffi::OsString;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::api::{Job, PictureSettings, SourceKind};
use crate::download::{Hash, Located, ask_source, download_into, locate_original, still_in_place};
use crate::error::JobError;
use crate::frames::{Input, NOT_VIDEO, make_video_picture};
use crate::image::{Made, make_image};
use crate::job::{JobContext, Progress, Stage, Waits, room_to_encode};
use crate::ranged::Reader;
use crate::raw::{embedded_jpeg, extract_to};
use crate::settings::JobLimits;
use crate::toolbox::reads_https;
use crate::tools::{Tools, run};
use crate::video::input_arg;

/// What a picture job fails with when its recipe's `sources` do not name
/// the original's kind, or the original has none.
pub const NOT_APPLICABLE: &str = "the recipe does not apply to this original";

/// What a HEIC FFmpeg cannot decode fails with.
pub const NOT_HEIC: &str = "not a HEIC image the app can read";

/// The RAW extensions, in lowercase, kept in step with `lk-services` and `lk-web`.
pub const RAW_EXTENSIONS: [&str; 22] = [
    "3fr", "arw", "cr2", "cr3", "crw", "dng", "erf", "iiq", "kdc", "mos", "mrw", "nef", "nrw",
    "orf", "pef", "raf", "rw2", "rwl", "sr2", "srf", "srw", "x3f",
];

/// The `ftyp` brands of a HEIF whose pictures are HEVC.
const HEVC_BRANDS: [&[u8; 4]; 6] = [b"heic", b"heix", b"heim", b"heis", b"hevc", b"hevx"];

/// The kind of an original from its name and content type, or `None` for
/// one no picture recipe applies to. The extension is what follows the
/// name's last `.`, in lowercase; a name with no `.`, or whose only `.` is
/// its first character (`.nef`), has none.
pub fn source_of(name: &str, content_type: &str) -> Option<SourceKind> {
    let extension = match name.rfind('.') {
        Some(dot) if dot > 0 => Some(name[dot + 1..].to_ascii_lowercase()),
        _ => None,
    };
    if extension.is_some_and(|ext| RAW_EXTENSIONS.contains(&ext.as_str())) {
        return Some(SourceKind::Raw);
    }
    let content_type = content_type.to_ascii_lowercase();
    if content_type.starts_with("video/") {
        Some(SourceKind::Video)
    } else if content_type.starts_with("image/") {
        Some(SourceKind::Image)
    } else {
        None
    }
}

/// Whether a file is a HEIF of HEVC pictures (a phone's HEIC), from its
/// first bytes (64 are enough): an `ftyp` box whose major brand, or one of
/// its compatible brands, is a HEVC brand.
pub fn is_hevc_heif(start: &[u8]) -> bool {
    if start.len() < 12 || &start[4..8] != b"ftyp" {
        return false;
    }
    let size = u32::from_be_bytes([start[0], start[1], start[2], start[3]]) as usize;
    let end = size.min(start.len());
    let is_hevc = |brand: &[u8; 4]| HEVC_BRANDS.contains(&brand);
    let major = start[8..12].as_chunks::<4>().0;
    let compatible = start
        .get(16..end)
        .map_or(&[][..], |brands| brands.as_chunks::<4>().0);
    major.iter().chain(compatible).any(is_hevc)
}

/// Whether the file starts as a HEIF of HEVC pictures (`is_hevc_heif` on
/// its first 64 bytes). A file that cannot be read is not.
pub(crate) fn file_is_hevc_heif(file: &Path) -> bool {
    let mut start = Vec::with_capacity(64);
    std::fs::File::open(file)
        .and_then(|f| f.take(64).read_to_end(&mut start))
        .is_ok()
        && is_hevc_heif(&start)
}

/// The largest picture a HEIC holds, as stored, from ffprobe, before any
/// is decoded: of each tile grid (its joined sides) and each stream, the one
/// of most pixels; a stream's sides are before any crop, so they may be a
/// little larger than its picture. A probe that fails, or names no sides,
/// is `Unsupported(NOT_HEIC)`; a cancel or the time limit is passed on.
pub async fn heic_sides(
    tools: &Tools,
    file: &Path,
    cancel: &CancellationToken,
    limit: Option<Duration>,
) -> Result<(u32, u32), JobError> {
    let not_heic = || JobError::Unsupported(NOT_HEIC.to_owned());
    let mut args: Vec<OsString> = [
        "-v",
        "error",
        "-of",
        "json",
        "-show_entries",
        "stream=width,height:stream_group_component=width,height",
    ]
    .map(OsString::from)
    .to_vec();
    args.push(input_arg(file));
    let ran = run(&tools.ffprobe, &args, cancel, limit).await?;
    if !ran.ok {
        return Err(not_heic());
    }
    let answer: Value = serde_json::from_str(&ran.stdout).map_err(|_| not_heic())?;
    largest(&answer).ok_or_else(not_heic)
}

/// Of every object in `value` with a `width` and a `height`, the sides of
/// the one of most pixels.
fn largest(value: &Value) -> Option<(u32, u32)> {
    let side = |key: &str| {
        value
            .get(key)
            .and_then(Value::as_u64)
            .and_then(|n| u32::try_from(n).ok())
    };
    let own = side("width").zip(side("height"));
    let inner: Vec<(u32, u32)> = match value {
        Value::Object(map) => map.values().filter_map(largest).collect(),
        Value::Array(items) => items.iter().filter_map(largest).collect(),
        _ => Vec::new(),
    };
    own.into_iter()
        .chain(inner)
        .max_by_key(|(w, h)| u64::from(*w) * u64::from(*h))
}

/// Where `decode_heic` writes its picture in `work`.
pub(crate) fn decoded_heic(work: &Path) -> PathBuf {
    work.join("heic.png")
}

/// Decodes a HEIC's primary picture with FFmpeg into `work/heic.png`, whole
/// and upright, under `limits.image_tool`. With no `-map`, FFmpeg takes the
/// tile grid's stream group and joins its tiles; its `autorotate` applies
/// the rotation (`irot`) and the mirror (`imir`); a gain map or a depth map
/// is an auxiliary item and is never chosen. A run that fails or writes no
/// file is `Unsupported(NOT_HEIC)` and leaves no file; a cancel or the time
/// limit is passed on as it is.
pub async fn decode_heic(
    tools: &Tools,
    file: &Path,
    work: &Path,
    cancel: &CancellationToken,
    limits: &JobLimits,
) -> Result<PathBuf, JobError> {
    let out = decoded_heic(work);
    // `-y` writes over it, but a run that writes nothing must not find one.
    let _ = std::fs::remove_file(&out);
    let mut args: Vec<OsString> = ["-hide_banner", "-nostdin", "-v", "error", "-i"]
        .map(OsString::from)
        .to_vec();
    args.push(input_arg(file));
    args.extend(
        [
            "-frames:v",
            "1",
            "-c:v",
            "png",
            "-f",
            "image2",
            "-update",
            "1",
            "-y",
        ]
        .map(OsString::from),
    );
    // With `-update 1` the name is a name, never a pattern of `%d`.
    args.push(input_arg(&out));
    let ran = run(&tools.ffmpeg, &args, cancel, limits.image_tool).await;
    let written = matches!(&ran, Ok(r) if r.ok)
        && std::fs::metadata(&out).is_ok_and(|m| m.is_file() && m.len() > 0);
    if !written {
        let _ = std::fs::remove_file(&out);
    }
    match ran {
        Err(error) => Err(error),
        Ok(_) if written => Ok(out),
        Ok(_) => Err(JobError::Unsupported(NOT_HEIC.to_owned())),
    }
}

/// Where a RAW's own picture is written in `work`, for `make_image`.
const PREVIEW_FILE: &str = "preview.jpg";
/// Where an original downloaded whole is written in `work`: an image on R2,
/// or a video there that the FFmpeg in use cannot read by ranges.
const ORIGINAL_FILE: &str = "original";

/// A picture job's variant, from only the bytes of its original it needs,
/// and the content hash to send for it. Nothing goes into the download
/// cache; an original the cache already holds is used where it is.
///
/// - The kind (`source_of`) must be among the recipe's `sources`, else the
///   job is `Unsupported(NOT_APPLICABLE)` before `source` is asked.
/// - A RAW: its embedded JPEG (`raw::embedded_jpeg`), read by ranges or in
///   place, written to `work/preview.jpg` and made by `make_image`.
/// - A video: `frames::make_video_picture`, FFmpeg reading the file in place
///   or the signed address by ranges; when the FFmpeg in use cannot read
///   `https` (`toolbox::reads_https`), the video is downloaded whole first.
/// - An image: used in place from the cache or a drive, else downloaded
///   whole into `work/original`; `make_image` decodes a HEIC first.
///
/// The hash is `Made` only after a whole download from R2 whose hash the
/// server wants: a RAW, a video read by ranges, or anything on a drive is
/// never read whole for it. The progress is `Downloading` until the original
/// is found (or downloaded), then `Encoding`.
pub(crate) async fn make_picture(
    ctx: &JobContext,
    job: &Job,
    settings: &PictureSettings,
    work: &Path,
    progress: &Progress,
    cancel: &CancellationToken,
    waits: &Waits,
) -> Result<(Made, Hash), JobError> {
    let kind = source_of(&job.asset.name, &job.asset.content_type)
        .filter(|kind| settings.applies_to(*kind))
        .ok_or_else(|| JobError::Unsupported(NOT_APPLICABLE.to_owned()))?;
    let limits = *ctx.limits.lock().unwrap_or_else(|e| e.into_inner());
    let size = job.asset.size;
    let located = locate_original(
        &ctx.client,
        &ctx.cache,
        job,
        cancel,
        waits.server_unit,
        &waits.transfer,
    )
    .await?;
    let downloading = |f| progress.report(Stage::Downloading, f);
    let encoding = |f| progress.report(Stage::Encoding, f);
    // A whole download from R2 into the work directory, which needs the
    // original's size free there. Each try after the first asks `source`
    // again for a fresh address.
    let again = || async move {
        let located =
            ask_source(&ctx.client, job, cancel, waits.server_unit, &waits.transfer).await?;
        match located {
            Located::Address { url, .. } => Ok(url),
            Located::Cached(_) | Located::Drive(_) => Err(JobError::Download(
                "the server's answers about the original disagree".into(),
            )),
        }
    };
    let download = |url: Url, hashing: bool| {
        let dest = work.join(ORIGINAL_FILE);
        async move {
            room_to_encode(ctx.host.as_ref(), work, size)?;
            let hash = download_into(
                url,
                again,
                &dest,
                size,
                hashing,
                &downloading,
                cancel,
                &waits.transfer,
            )
            .await?;
            let hash = hash.map_or(Hash::NotWanted, Hash::Made);
            Ok::<_, JobError>((dest, hash))
        }
    };

    // An original on a drive that fails as unsupported is looked at again
    // (`lost_on_the_drive`).
    let drive = match &located {
        Located::Drive(path) => Some(path.clone()),
        Located::Cached(_) | Located::Address { .. } => None,
    };
    let made: Result<(Made, Hash), JobError> = async {
        match kind {
            SourceKind::Raw => {
                let reader = match located {
                    Located::Cached(path) | Located::Drive(path) => Reader::file(path, size),
                    Located::Address { url, .. } => {
                        Reader::address(url, size, waits.transfer, cancel.clone())?
                    }
                };
                // A read in place waits on the system, not on the cancel. The
                // JPEG is written as it is read, a chunk at a time, into room
                // checked for its length.
                let file = work.join(PREVIEW_FILE);
                or_cancel(cancel, async {
                    let preview = embedded_jpeg(&reader).await?;
                    room_to_encode(ctx.host.as_ref(), work, preview.length)?;
                    extract_to(&reader, &preview, &file).await
                })
                .await?;
                downloading(1.0);
                let made = make_image(
                    &ctx.tools,
                    &file,
                    &settings.image,
                    work,
                    &encoding,
                    cancel,
                    &limits,
                )
                .await?;
                Ok((made, Hash::NotWanted))
            }
            SourceKind::Video => {
                let (input, hash) = match located {
                    Located::Cached(path) | Located::Drive(path) => {
                        (Input::File(path), Hash::NotWanted)
                    }
                    // An empty object is no video: no storage is asked for it.
                    Located::Address { .. } if size == 0 => {
                        return Err(JobError::Unsupported(NOT_VIDEO.to_owned()));
                    }
                    Located::Address { url, hash_wanted } => {
                        if reads_https(&ctx.tools, cancel).await {
                            // One byte through the app's own client first: a
                            // storage that fails is then `download_failed`, said
                            // as a download says it.
                            let reader =
                                Reader::address(url.clone(), size, waits.transfer, cancel.clone())?;
                            reader.read(0, 1).await?;
                            (Input::Address(url), Hash::NotWanted)
                        } else {
                            if cancel.is_cancelled() {
                                return Err(JobError::Cancelled);
                            }
                            let (file, hash) = download(url, hash_wanted).await?;
                            (Input::File(file), hash)
                        }
                    }
                };
                downloading(1.0);
                let made = make_video_picture(
                    &ctx.tools,
                    &input,
                    settings,
                    work,
                    &encoding,
                    cancel,
                    &limits,
                    waits.transfer.idle_limit,
                )
                .await?;
                Ok((made, hash))
            }
            SourceKind::Image => {
                let (file, hash) = match located {
                    Located::Cached(path) | Located::Drive(path) => (path, Hash::NotWanted),
                    Located::Address { url, hash_wanted } => download(url, hash_wanted).await?,
                };
                downloading(1.0);
                let made = make_image(
                    &ctx.tools,
                    &file,
                    &settings.image,
                    work,
                    &encoding,
                    cancel,
                    &limits,
                )
                .await?;
                Ok((made, hash))
            }
        }
    }
    .await;
    match made {
        Ok(made) => Ok(made),
        Err(error) => Err(lost_on_the_drive(error, drive.as_deref(), size).await),
    }
}

/// An `Unsupported` failure of an original read in place on a drive is a
/// `Download` failure when the file is no longer there with its size (or
/// cannot be opened): a share that drops in the middle of FFmpeg's read
/// makes it fail as bytes that are no HEIC or no video would, and
/// `unsupported_input` is never put back (contract settlement 6). Anything
/// else is as it was.
async fn lost_on_the_drive(error: JobError, drive: Option<&Path>, size: u64) -> JobError {
    match (error, drive) {
        (JobError::Unsupported(detail), Some(path)) => match still_in_place(path, size).await {
            Ok(()) => JobError::Unsupported(detail),
            Err(lost) => JobError::Download(lost),
        },
        (error, _) => error,
    }
}

/// `work` unless `cancel` fires first: a read in place runs on a thread
/// that may wait on the system, and is let go.
async fn or_cancel<T>(
    cancel: &CancellationToken,
    work: impl Future<Output = Result<T, JobError>>,
) -> Result<T, JobError> {
    tokio::select! {
        biased;
        () = cancel.cancelled() => Err(JobError::Cancelled),
        done = work => done,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(error: JobError) -> String {
        format!("{error:?}")
    }

    #[tokio::test]
    async fn an_unsupported_original_gone_from_its_drive_is_a_download_failure() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("IMG_1.HEIC");
        std::fs::write(&file, b"twelve bytes").unwrap();
        let not_heic = || JobError::Unsupported(NOT_HEIC.to_owned());
        // There with its size: the file itself is at fault.
        assert_eq!(
            said(lost_on_the_drive(not_heic(), Some(&file), 12).await),
            said(not_heic())
        );
        // Another size, or gone: the drive dropped while it was read.
        assert!(matches!(
            lost_on_the_drive(not_heic(), Some(&file), 13).await,
            JobError::Download(_)
        ));
        let gone = dir.path().join("gone.mov");
        assert!(matches!(
            lost_on_the_drive(
                JobError::Unsupported(crate::frames::NOT_VIDEO.to_owned()),
                Some(&gone),
                12
            )
            .await,
            JobError::Download(_)
        ));
        // Not on a drive, or not unsupported: as it was.
        assert_eq!(
            said(lost_on_the_drive(not_heic(), None, 13).await),
            said(not_heic())
        );
        assert_eq!(
            said(lost_on_the_drive(JobError::Cancelled, Some(&gone), 12).await),
            said(JobError::Cancelled)
        );
    }
}
