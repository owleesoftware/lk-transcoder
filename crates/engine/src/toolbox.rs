//! FFmpeg and libvips, fetched by the app itself: the pins of
//! `tools.lock.json` (compiled in), where each tool is taken from, the
//! download of each archive with its SHA-256 checked as it arrives, the
//! unpacking of only the files the pin names, and the probe that says the
//! tools work.
//!
//! The tools live in `<data_dir>/tools/<lock id>/` as `ffmpeg/ffmpeg.exe`,
//! `ffmpeg/ffprobe.exe`, `vips/bin/…` and `licences/…`, with `ready.json`
//! written last. That folder is made under `<lock id>.part/` beside it and
//! becomes visible by one rename once every file is in it (a folder of the
//! same name already there is first moved aside to `<lock id>.earlier`, and
//! removed once the new one is in place). A tool may instead be taken from
//! a folder of one's own, which is never downloaded into.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use reqwest::redirect::Policy;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;
use tokio_util::sync::CancellationToken;

use crate::download::Pacing;
use crate::error::JobError;
use crate::hash::hex;
use crate::host::Host;
use crate::tools::{self, Tools};

/// The pins, as the build scripts read them too.
const LOCK: &str = include_str!("../../../tools.lock.json");
/// The folder of the data directory that holds the tools.
const TOOLS: &str = "tools";
/// Written last into a finished folder: every file unpacked, with its size.
const READY: &str = "ready.json";
/// Tries of one archive's download, as an original has.
const TRIES: u32 = 3;
/// The redirects a download follows (GitHub sends each release asset on).
const REDIRECTS: usize = 10;
/// Tries of a rename into place, and the wait between two: an antivirus may
/// hold a new `.exe` for a moment, and an old folder may still be in use.
const RENAME_TRIES: u32 = 20;
const RENAME_WAIT: Duration = Duration::from_millis(250);
/// The encoders `ffmpeg -encoders` must list.
const ENCODERS: [&str; 2] = ["libx264", "libx265"];
/// The filters `ffmpeg -filters` must list for an HDR video's tone map. They
/// are not part of what "works" means: a folder of one's own without them
/// still passes the gate, and only an HDR job fails, saying which is missing.
pub const TONE_MAPPING: [&str; 2] = ["zscale", "tonemap"];

/// One archive of `tools.lock.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pin {
    /// `"ffmpeg"` or `"libvips"`.
    pub name: &'static str,
    pub version: String,
    /// Where the archive is downloaded from: `https` only.
    pub url: String,
    /// The archive's SHA-256, 64 hex digits.
    pub sha256: String,
    /// The archive's size in bytes.
    pub size: u64,
    /// The bytes of the files the pin names, once unpacked.
    pub unpacked: u64,
    /// The words shown to the user for the build's licence.
    pub licence: String,
    /// A path inside the archive and where it goes under the tools' folder;
    /// a path ending in `/` is a whole folder.
    pub files: Vec<(String, String)>,
}

#[derive(Deserialize)]
struct Lock {
    archives: Vec<Archive>,
}

#[derive(Deserialize)]
struct Archive {
    name: String,
    version: String,
    url: String,
    sha256: String,
    size: u64,
    unpacked: u64,
    licence: String,
    files: BTreeMap<String, String>,
}

/// The pins of `tools.lock.json`, as compiled in.
pub fn pins() -> Vec<Pin> {
    let lock: Lock = serde_json::from_str(LOCK).expect("tools.lock.json is a lock of archives");
    lock.archives
        .into_iter()
        .map(|archive| Pin {
            name: match archive.name.as_str() {
                "ffmpeg" => "ffmpeg",
                "libvips" => "libvips",
                other => panic!("tools.lock.json pins {other}, which the app does not run"),
            },
            version: archive.version,
            url: archive.url,
            sha256: archive.sha256,
            size: archive.size,
            unpacked: archive.unpacked,
            licence: archive.licence,
            files: archive.files.into_iter().collect(),
        })
        .collect()
}

/// The first 12 hex digits of the SHA-256 of `tools.lock.json` as compiled
/// in: the name of the tools' folder, so that new pins are a new folder.
pub fn lock_id() -> String {
    hex(&Sha256::digest(LOCK.as_bytes()))[..12].to_owned()
}

/// The folders of one's own copy of the tools; `None` is the app's download.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Own {
    /// Holds `ffmpeg.exe` and `ffprobe.exe`.
    pub ffmpeg_dir: Option<PathBuf>,
    /// Holds `vips.exe` and `vipsheader.exe`.
    pub vips_dir: Option<PathBuf>,
}

impl Own {
    /// Whether `pin`'s tool is taken from a folder of one's own, and so not
    /// downloaded.
    fn covers(&self, pin: &Pin) -> bool {
        match pin.name {
            "ffmpeg" => self.ffmpeg_dir.is_some(),
            "libvips" => self.vips_dir.is_some(),
            _ => false,
        }
    }
}

/// Why the tools are not ready.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Missing {
    /// This program is not there.
    File(PathBuf),
    /// This tool cannot be started, or ends with an error: what it said, or
    /// what the system said, with the data folder's path taken out.
    DoesNotRun { tool: String, detail: String },
    /// FFmpeg does not list this encoder.
    Encoder(String),
}

/// The pins a fetch downloads: those whose tool is not a folder of one's own.
pub fn wanted<'a>(pins: &'a [Pin], own: &Own) -> Vec<&'a Pin> {
    pins.iter().filter(|pin| !own.covers(pin)).collect()
}

/// The tools' own folder in `data_dir`.
fn home(data_dir: &Path) -> PathBuf {
    data_dir.join(TOOLS).join(lock_id())
}

/// Where each tool is taken from: a folder of one's own when set, else
/// `<data_dir>/tools/<lock_id>`.
pub fn locate(data_dir: &Path, own: &Own) -> Tools {
    let mut tools = Tools::in_dir(&home(data_dir));
    if let Some(dir) = &own.ffmpeg_dir {
        tools = tools.with_ffmpeg_in(dir);
    }
    if let Some(dir) = &own.vips_dir {
        tools = tools.with_vips_in(dir);
    }
    tools
}

/// Each tool's name, program and the argument that asks its version.
fn programs(tools: &Tools) -> [(&'static str, &Path, &'static str); 4] {
    [
        ("ffmpeg", &tools.ffmpeg, "-version"),
        ("ffprobe", &tools.ffprobe, "-version"),
        ("vips", &tools.vips, "--version"),
        ("vipsheader", &tools.vipsheader, "--version"),
    ]
}

/// Every file there (cheap: no tool is run). Used before each check-in. A
/// bare name (the tests' tools on the path) is found by the system when it
/// runs, so there is nothing to look at for it.
pub fn present(tools: &Tools) -> Result<(), Missing> {
    for (_, program, _) in programs(tools) {
        let bare = program
            .parent()
            .is_none_or(|parent| parent.as_os_str().is_empty());
        if !bare && !program.is_file() {
            return Err(Missing::File(program.to_path_buf()));
        }
    }
    Ok(())
}

/// `present`, then the four version runs and the encoders line. No run has a
/// time limit; a cancel ends it.
pub async fn probe(tools: &Tools, cancel: &CancellationToken) -> Result<(), Missing> {
    present(tools)?;
    for (tool, program, flag) in programs(tools) {
        answer(tool, program, &[flag], cancel).await?;
    }
    let listed = answer(
        "ffmpeg",
        &tools.ffmpeg,
        &["-hide_banner", "-encoders"],
        cancel,
    )
    .await?;
    match first_missing(&listed, &ENCODERS) {
        Some(encoder) => Err(Missing::Encoder(encoder)),
        None => Ok(()),
    }
}

/// The first of `wanted` that a listing of `ffmpeg -encoders` or `-filters`
/// does not hold: a name counts when it is the whole second field of a line.
fn first_missing(listing: &str, wanted: &[&str]) -> Option<String> {
    wanted
        .iter()
        .find(|name| {
            !listing
                .lines()
                .any(|line| line.split_whitespace().nth(1) == Some(**name))
        })
        .map(|name| (*name).to_owned())
}

/// The first of `TONE_MAPPING` that `ffmpeg -hide_banner -filters` does not
/// list, none when both are. A run that fails or is cancelled answers the
/// first. No time limit; a cancel ends it.
pub async fn missing_filter(tools: &Tools, cancel: &CancellationToken) -> Option<String> {
    match answer(
        "ffmpeg",
        &tools.ffmpeg,
        &["-hide_banner", "-filters"],
        cancel,
    )
    .await
    {
        Ok(listed) => first_missing(&listed, &TONE_MAPPING),
        Err(_) => Some(TONE_MAPPING[0].to_owned()),
    }
}

/// The answers of `reads_https`, by the FFmpeg asked, for this run of the app.
static READS_HTTPS: std::sync::Mutex<BTreeMap<PathBuf, bool>> =
    std::sync::Mutex::new(BTreeMap::new());

/// Whether this FFmpeg reads `https` as a video's pictures need it: by
/// ranges at the signed address, in requests it bounds and tries again
/// (`frames::ADDRESS_REQUESTS`). Otherwise the video is downloaded whole.
/// `ffmpeg -hide_banner -protocols` must list `https` among its inputs, and
/// `ffmpeg -hide_banner -h protocol=http` every one of those options (an
/// older FFmpeg lacks the bounds). Asked once for each FFmpeg in a run of the app, the
/// answer kept; a run that fails or is cancelled answers false and is not
/// kept, so it is asked again. No time limit; a cancel ends it.
pub async fn reads_https(tools: &Tools, cancel: &CancellationToken) -> bool {
    let known = READS_HTTPS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&tools.ffmpeg)
        .copied();
    if let Some(known) = known {
        return known;
    }
    let ask = |args| answer("ffmpeg", &tools.ffmpeg, args, cancel);
    let Ok(protocols) = ask(&["-hide_banner", "-protocols"]).await else {
        return false;
    };
    let reads = if lists_input_protocol(&protocols, "https") {
        let Ok(help) = ask(&["-hide_banner", "-h", "protocol=http"]).await else {
            return false;
        };
        takes_bounded_requests(&help)
    } else {
        false
    };
    READS_HTTPS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(tools.ffmpeg.clone(), reads);
    reads
}

/// Whether the listing of `ffmpeg -protocols` names `protocol` among its
/// inputs: a line of that word alone after `Input:` and before `Output:`.
pub fn lists_input_protocol(listing: &str, protocol: &str) -> bool {
    listing
        .lines()
        .map(str::trim)
        .skip_while(|line| *line != "Input:")
        .take_while(|line| *line != "Output:")
        .any(|line| line == protocol)
}

/// Whether the help of FFmpeg's `http` protocol lists every option of
/// `frames::ADDRESS_REQUESTS` (the bounds of a request and its retries),
/// each the first word of a line.
pub fn takes_bounded_requests(help: &str) -> bool {
    crate::frames::ADDRESS_REQUESTS
        .iter()
        .filter(|word| word.starts_with('-'))
        .all(|option| {
            help.lines()
                .any(|line| line.split_whitespace().next() == Some(*option))
        })
}

/// What `program` wrote on its standard output, when it ended with 0.
async fn answer(
    tool: &str,
    program: &Path,
    args: &[&str],
    cancel: &CancellationToken,
) -> Result<String, Missing> {
    let args: Vec<OsString> = args.iter().map(OsString::from).collect();
    let does_not_run = |detail: String| Missing::DoesNotRun {
        tool: tool.to_owned(),
        detail: match data_dir_of(program) {
            Some(data_dir) => crate::job::without_data_dir(&detail, data_dir),
            None => detail,
        },
    };
    match tools::run(program, &args, cancel, None).await {
        Ok(ran) if ran.ok => Ok(ran.stdout),
        Ok(ran) => {
            let line = tools::last_line(&ran.stderr);
            Err(does_not_run(if line.is_empty() {
                "it ended with an error".to_owned()
            } else {
                line
            }))
        }
        Err(JobError::Cancelled) => Err(does_not_run("the check was stopped".to_owned())),
        // The system's own words: "cannot run ffmpeg: <why>".
        Err(JobError::Encoder(detail)) => Err(does_not_run(detail)),
        Err(other) => Err(does_not_run(other.to_string())),
    }
}

/// The data directory of a program the app downloaded, which sits under
/// `<data_dir>/tools/<lock_id>/`; none for a folder of one's own.
fn data_dir_of(program: &Path) -> Option<&Path> {
    let id = lock_id();
    program
        .ancestors()
        .find(|dir| {
            dir.file_name().is_some_and(|name| name == id.as_str())
                && dir
                    .parent()
                    .and_then(Path::file_name)
                    .is_some_and(|name| name == TOOLS)
        })
        .and_then(Path::parent)
        .and_then(Path::parent)
}

/// How a fetch ended when the tools are not in place.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FetchError {
    /// The data folder's volume has `has` bytes free, and the download needs `needs`.
    #[error("needs {needs} bytes free, has {has}")]
    NoSpace { needs: u64, has: u64 },
    /// The archive could not be had, three times: why, with no address.
    #[error("the download failed: {0}")]
    Unreachable(String),
    /// The server of the pin `name` refused the download with `status`, a
    /// 4xx but a 403 or a 429 (a limit, which is `Unreachable` after three
    /// tries): the address is gone or not given to this app. A 404 or a 410
    /// is asked once; any other refusal three times.
    #[error("{name} could not be downloaded: its address answered {status}")]
    Refused { name: String, status: u16 },
    /// What came, three times, was not the pinned archive (another SHA-256 or
    /// another size). It was deleted and never unpacked.
    #[error("the download is not the pinned archive")]
    NotTheFile,
    /// The archive could not be unpacked, or names a path that is refused.
    #[error("the archive cannot be unpacked: {0}")]
    Unpack(String),
    #[error("the download was cancelled")]
    Cancelled,
}

/// Downloads and unpacks the pins whose tool is not a folder of one's own,
/// into `<data_dir>/tools/<lock_id>`; `progress` gets bytes so far and bytes
/// in all, never fewer than it was last given. Removes other folders under
/// `<data_dir>/tools` once ready.
///
/// `fresh` downloads them again even when the copy there is ready by its
/// `ready.json` (a file of the right size may still be broken); the copy
/// there is replaced only once the new one is whole.
///
/// The caller must hold the data folder's lock (the one `Engine::start`
/// takes): two fetches into one folder would write each other's part folder,
/// and the files unpacked would no longer be the bytes that were hashed.
pub async fn fetch(
    data_dir: &Path,
    own: &Own,
    fresh: bool,
    host: &dyn Host,
    version: &str,
    progress: &(dyn Fn(u64, u64) + Sync),
    cancel: &CancellationToken,
) -> Result<(), FetchError> {
    fetch_from(
        &pins(),
        data_dir,
        own,
        fresh,
        host,
        version,
        progress,
        cancel,
        &Pacing::default(),
    )
    .await
}

/// A rename of a folder: `std::fs::rename`, or the tests' own.
pub type Rename = dyn Fn(&Path, &Path) -> std::io::Result<()> + Send + Sync;

/// How a finished folder is put in place: the rename, tried `tries` times
/// `wait` apart while it fails. The tests give a rename that fails.
#[derive(Clone)]
pub struct Renames {
    pub rename: Arc<Rename>,
    pub tries: u32,
    pub wait: Duration,
}

impl Default for Renames {
    fn default() -> Renames {
        Renames {
            rename: Arc::new(|from: &Path, to: &Path| std::fs::rename(from, to)),
            tries: RENAME_TRIES,
            wait: RENAME_WAIT,
        }
    }
}

/// `fetch` of these pins, with these waits: the tests give their own.
///
/// When every pin wanted is ready (listed in `ready.json` with the same
/// SHA-256, each of its files there with its size), nothing is asked, unless
/// `fresh`.
/// Otherwise every pin wanted is fetched again: the volume must first have
/// twice each archive's size and its `unpacked` bytes free, else `NoSpace`
/// before any request; then, with the archives downloaded, the size of the
/// files to unpack as the archives themselves give it, as a net.
#[allow(clippy::too_many_arguments)]
pub async fn fetch_from(
    pins: &[Pin],
    data_dir: &Path,
    own: &Own,
    fresh: bool,
    host: &dyn Host,
    version: &str,
    progress: &(dyn Fn(u64, u64) + Sync),
    cancel: &CancellationToken,
    pacing: &Pacing,
) -> Result<(), FetchError> {
    fetch_with(
        pins,
        data_dir,
        own,
        fresh,
        host,
        version,
        progress,
        cancel,
        pacing,
        &Renames::default(),
    )
    .await
}

/// `fetch_from`, with these renames: the tests give their own.
#[allow(clippy::too_many_arguments)]
pub async fn fetch_with(
    pins: &[Pin],
    data_dir: &Path,
    own: &Own,
    fresh: bool,
    host: &dyn Host,
    version: &str,
    progress: &(dyn Fn(u64, u64) + Sync),
    cancel: &CancellationToken,
    pacing: &Pacing,
    renames: &Renames,
) -> Result<(), FetchError> {
    if cancel.is_cancelled() {
        return Err(FetchError::Cancelled);
    }
    let tools_dir = data_dir.join(TOOLS);
    let id = lock_id();
    let home = tools_dir.join(&id);
    recover_earlier(&home);
    let wanted = wanted(pins, own);
    if !fresh && is_ready(&home, &wanted) {
        remove_others(&tools_dir, &id);
        return Ok(());
    }
    // Both tools are folders of one's own: there is nothing to download.
    if wanted.is_empty() {
        return Ok(());
    }
    for pin in &wanted {
        check_pin(pin)?;
    }

    let needs = wanted
        .iter()
        .map(|pin| pin.size.saturating_mul(2).saturating_add(pin.unpacked))
        .fold(0u64, u64::saturating_add);
    std::fs::create_dir_all(&tools_dir)
        .map_err(|_| FetchError::Unpack("the tools' folder cannot be made".into()))?;
    // A volume whose free space cannot be read is taken as full.
    let has = host.free_space(&tools_dir).unwrap_or(0);
    if has < needs {
        let _ = std::fs::remove_dir(&tools_dir);
        return Err(FetchError::NoSpace { needs, has });
    }

    let part = tools_dir.join(format!("{id}.part"));
    let _ = std::fs::remove_dir_all(&part);
    let made = match std::fs::create_dir(&part) {
        Ok(()) => {
            let fetching = Fetching {
                wanted: &wanted,
                part: &part,
                home: &home,
                id: &id,
                host,
                progress,
                shown: AtomicU64::new(0),
                cancel,
                pacing,
                renames,
            };
            fetching.run(version).await
        }
        Err(_) => Err(FetchError::Unpack(
            "the tools' folder cannot be made".into(),
        )),
    };
    let _ = std::fs::remove_dir_all(&part);
    match made {
        Ok(()) => {
            remove_others(&tools_dir, &id);
            Ok(())
        }
        Err(error) => {
            // Only when empty: earlier copies stay.
            let _ = std::fs::remove_dir(&tools_dir);
            Err(error)
        }
    }
}

/// Where the folder in place waits while a new one takes its place:
/// `<lock id>.earlier`, beside it and outside the part folder, so that a
/// failed fetch's clean-up never removes it.
fn earlier_of(home: &Path) -> PathBuf {
    let mut name = home.file_name().unwrap_or_default().to_owned();
    name.push(".earlier");
    home.with_file_name(name)
}

/// An earlier folder left aside by a fetch whose renames all failed: put
/// back when nothing is in its place (the next fetch then finds it ready,
/// or replaces it as any folder in place), else removed, being stale.
/// Called under the data folder's lock.
fn recover_earlier(home: &Path) {
    let earlier = earlier_of(home);
    if !earlier.exists() {
        return;
    }
    if home.exists() || std::fs::rename(&earlier, home).is_err() {
        let _ = std::fs::remove_dir_all(&earlier);
    }
}

/// A pin's address and paths, checked before anything is asked.
fn check_pin(pin: &Pin) -> Result<(), FetchError> {
    let secure = url::Url::parse(&pin.url).is_ok_and(|url| pin_allowed(&url));
    if !secure {
        return Err(FetchError::Unreachable(format!(
            "the address of {} is not https",
            pin.name
        )));
    }
    for (from, to) in &pin.files {
        if !inside(from) || !inside(to) || from.ends_with('/') != to.ends_with('/') {
            return Err(FetchError::Unpack(format!(
                "the lock maps {from} of {} to {to}, which is not a path inside the tools",
                pin.name
            )));
        }
    }
    Ok(())
}

/// A pin's address: `https`, or plain `http` to a loopback IP (the tests'
/// servers; never the name `localhost`, which a system can point elsewhere),
/// as `code::signed_address_allowed` takes the server's.
fn pin_allowed(url: &url::Url) -> bool {
    match url.scheme() {
        "https" => true,
        "http" => loopback(url),
        _ => false,
    }
}

/// Whether a download pinned at `pin` may be sent on to `to`: `https`
/// always; plain `http` only from a plain `http` loopback pin to a loopback
/// IP. An `https` pin is never sent to plain `http`.
fn follows(pin: &url::Url, to: &url::Url) -> bool {
    match to.scheme() {
        "https" => true,
        "http" => pin.scheme() == "http" && loopback(pin) && loopback(to),
        _ => false,
    }
}

/// Whether the host of `url` is a loopback IP address.
fn loopback(url: &url::Url) -> bool {
    match url.host() {
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        _ => false,
    }
}

/// `renames.rename`, tried again for up to `renames.tries` times
/// `renames.wait` (by default `std::fs::rename`, 20 times 250 milliseconds,
/// about five seconds) while it fails. A cancel, before a try or during a
/// wait, ends it at once with no further try.
async fn rename_with(
    renames: &Renames,
    from: &Path,
    to: &Path,
    cancel: &CancellationToken,
) -> Result<(), RenameFailed> {
    let mut tries = 1;
    loop {
        if cancel.is_cancelled() {
            return Err(RenameFailed::Cancelled);
        }
        match (renames.rename)(from, to) {
            Ok(()) => return Ok(()),
            Err(_) if tries >= renames.tries => return Err(RenameFailed::Failed),
            Err(_) => {
                tries += 1;
                tokio::select! {
                    () = cancel.cancelled() => return Err(RenameFailed::Cancelled),
                    () = tokio::time::sleep(renames.wait) => {}
                }
            }
        }
    }
}

/// Why `rename_with` gave up.
#[derive(Debug)]
enum RenameFailed {
    /// Every try failed.
    Failed,
    Cancelled,
}

/// A relative path with `/` that stays inside the folder it is relative to
/// and names a file Windows can make: no part is empty, `.` or `..`, holds a
/// `:`, ends in a dot or a space, or is a name Windows reserves (`CON`,
/// `NUL`, `COM1`, `CONIN$`…, with any extension). A folder's path may end
/// in `/`.
fn inside(path: &str) -> bool {
    if path.is_empty() || path.contains('\\') || path.contains('\0') || path.starts_with('/') {
        return false;
    }
    let path = path.strip_suffix('/').unwrap_or(path);
    path.split('/').all(|part| {
        !part.is_empty()
            && part != "."
            && part != ".."
            && !part.contains(':')
            && !part.ends_with('.')
            && !part.ends_with(' ')
            && !reserved(part)
    })
}

/// A device name of Windows, whatever its case and extension.
fn reserved(part: &str) -> bool {
    let stem = part.split('.').next().unwrap_or(part).to_ascii_lowercase();
    let mut chars = stem.chars();
    let head: String = chars.by_ref().take(3).collect();
    let rest: Vec<char> = chars.collect();
    match (head.as_str(), rest.as_slice()) {
        ("con" | "prn" | "aux" | "nul", []) => true,
        ("con", ['i', 'n', '$'] | ['o', 'u', 't', '$']) => true,
        ("clo", ['c', 'k', '$']) => true,
        ("com" | "lpt", [c]) => c.is_ascii_digit() || matches!(c, '¹' | '²' | '³'),
        _ => false,
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct Ready {
    lock: String,
    archives: Vec<ReadyArchive>,
}

#[derive(Debug, Serialize, Deserialize)]
struct ReadyArchive {
    name: String,
    version: String,
    sha256: String,
    files: Vec<ReadyFile>,
}

#[derive(Debug, Serialize, Deserialize)]
struct ReadyFile {
    path: String,
    size: u64,
}

/// Whether `home` holds every pin of `wanted`, by its `ready.json`: the same
/// SHA-256, each file listed there with its size.
fn is_ready(home: &Path, wanted: &[&Pin]) -> bool {
    let ready: Option<Ready> = std::fs::read(home.join(READY))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok());
    let archives = ready.map(|r| r.archives).unwrap_or_default();
    wanted.iter().all(|pin| {
        archives.iter().any(|archive| {
            archive.name == pin.name
                && archive.sha256 == pin.sha256
                && !archive.files.is_empty()
                && archive.files.iter().all(|file| {
                    inside(&file.path)
                        && std::fs::metadata(at(home, &file.path))
                            .is_ok_and(|m| m.is_file() && m.len() == file.size)
                })
        })
    })
}

/// `relative`, a path with `/`, under `dir`.
fn at(dir: &Path, relative: &str) -> PathBuf {
    let mut path = dir.to_path_buf();
    path.extend(relative.split('/').filter(|part| !part.is_empty()));
    path
}

/// Removes everything under `tools_dir` but the folder `id`: earlier copies,
/// and what a fetch cut short left.
fn remove_others(tools_dir: &Path, id: &str) {
    let Ok(entries) = std::fs::read_dir(tools_dir) else {
        return;
    };
    for entry in entries.flatten() {
        if entry.file_name() == id {
            continue;
        }
        let path = entry.path();
        if path.is_dir() {
            let _ = std::fs::remove_dir_all(&path);
        } else {
            let _ = std::fs::remove_file(&path);
        }
    }
}

/// One fetch's work, inside its part folder.
struct Fetching<'a> {
    wanted: &'a [&'a Pin],
    part: &'a Path,
    home: &'a Path,
    id: &'a str,
    host: &'a dyn Host,
    progress: &'a (dyn Fn(u64, u64) + Sync),
    /// The most bytes `progress` was given: a new try starts its archive
    /// again, and the progress shown holds until it passes that.
    shown: AtomicU64,
    cancel: &'a CancellationToken,
    pacing: &'a Pacing,
    renames: &'a Renames,
}

impl Fetching<'_> {
    /// Downloads every archive, then unpacks them into `<part>/<id>`, writes
    /// `ready.json` and renames that folder to `home`.
    async fn run(&self, version: &str) -> Result<(), FetchError> {
        let http = client(version)?;
        let all = self
            .wanted
            .iter()
            .map(|pin| pin.size)
            .fold(0u64, u64::saturating_add);
        let mut done = 0u64;
        let mut archives = Vec::new();
        for pin in self.wanted {
            let file = self.part.join(format!("{}.zip", pin.name));
            self.download(&http, pin, &file, done, all).await?;
            done = done.saturating_add(pin.size);
            archives.push(((*pin).clone(), file));
        }

        let listed = archives.clone();
        let plans = blocking(move || {
            listed
                .iter()
                .map(|(pin, file)| plan(pin, file))
                .collect::<Result<Vec<_>, _>>()
        })
        .await?;
        // Two entries to one file (twice in the archive, or names that differ
        // only in case, which Windows and a Mac take for one) are refused
        // before anything is written.
        let mut targets = std::collections::HashSet::new();
        for chosen in plans.iter().flatten() {
            if !targets.insert(chosen.path.to_lowercase()) {
                return Err(FetchError::Unpack(format!(
                    "{} would be written twice",
                    chosen.path
                )));
            }
        }
        let needs = plans
            .iter()
            .flatten()
            .map(|chosen| chosen.entry.size)
            .fold(0u64, u64::saturating_add);
        let has = self.host.free_space(self.part).unwrap_or(0);
        if has < needs {
            return Err(FetchError::NoSpace { needs, has });
        }

        let tree = self.part.join(self.id);
        let into = tree.clone();
        let cancel = self.cancel.clone();
        let id = self.id.to_owned();
        blocking(move || {
            let mut ready = Ready {
                lock: id,
                archives: Vec::new(),
            };
            for ((pin, file), chosen) in archives.iter().zip(&plans) {
                let files = unpack(pin, file, chosen, &into, &cancel)?;
                ready.archives.push(ReadyArchive {
                    name: pin.name.to_owned(),
                    version: pin.version.clone(),
                    sha256: pin.sha256.clone(),
                    files,
                });
            }
            let json = serde_json::to_vec_pretty(&ready).map_err(|_| cannot_write())?;
            std::fs::write(into.join(READY), json).map_err(|_| cannot_write())
        })
        .await?;

        // One rename makes the finished folder visible; a folder of the same
        // name already there (its `ready.json` did not match, or the fetch
        // is fresh) is first moved aside to `<lock id>.earlier`, outside the
        // part folder, and removed with the other folders once the new one
        // is in place. Each rename is tried for some seconds. When one still
        // fails, the error is the answer and the part folder, with the
        // archives downloaded and the files unpacked, is removed by the
        // caller: the next fetch downloads them again, as no download is
        // resumed. That is accepted because it is rare (a folder held for
        // longer than the tries) and leaves no half-trusted state behind.
        // The earlier folder is put back when it was moved; when that fails
        // too it stays aside, never removed with the part folder, and the
        // next fetch puts it back (`recover_earlier`).
        let earlier = earlier_of(self.home);
        let moved = if self.home.exists() {
            match rename_with(self.renames, self.home, &earlier, self.cancel).await {
                Ok(()) => true,
                Err(RenameFailed::Cancelled) => return Err(FetchError::Cancelled),
                Err(RenameFailed::Failed) => {
                    return Err(FetchError::Unpack(
                        "the earlier tools cannot be moved".into(),
                    ));
                }
            }
        } else {
            false
        };
        if let Err(failed) = rename_with(self.renames, &tree, self.home, self.cancel).await {
            // Put back whatever the cancel: it is the folder the app had.
            if moved {
                let _ =
                    rename_with(self.renames, &earlier, self.home, &CancellationToken::new()).await;
            }
            return Err(match failed {
                RenameFailed::Cancelled => FetchError::Cancelled,
                RenameFailed::Failed => {
                    FetchError::Unpack("the tools cannot be put in place".into())
                }
            });
        }
        Ok(())
    }

    /// Hands `so_far` to `progress`, or what it was given before when that
    /// was more.
    fn show(&self, so_far: u64, all: u64) {
        let before = self.shown.fetch_max(so_far, Ordering::Relaxed);
        (self.progress)(before.max(so_far), all);
    }

    /// Up to three tries of `pin`'s archive into `file`, but one for a 404 or
    /// a 410; each failed try deletes what it wrote.
    async fn download(
        &self,
        http: &reqwest::Client,
        pin: &Pin,
        file: &Path,
        done: u64,
        all: u64,
    ) -> Result<(), FetchError> {
        let mut last = FetchError::Unreachable("the download did not start".into());
        for attempt in 0..TRIES {
            if attempt > 0 {
                let wait = self.pacing.retry_unit * attempt;
                tokio::select! {
                    () = self.cancel.cancelled() => return Err(FetchError::Cancelled),
                    () = tokio::time::sleep(wait) => {}
                }
            }
            let Err(error) = self.try_once(http, pin, file, done, all).await else {
                return Ok(());
            };
            // Deleted before any answer, `NotTheFile` among them.
            let _ = tokio::fs::remove_file(file).await;
            // A cancel, and an address that is not there (404) or gone for
            // good (410), are not tried again.
            if matches!(
                error,
                FetchError::Cancelled
                    | FetchError::Refused {
                        status: 404 | 410,
                        ..
                    }
            ) {
                return Err(error);
            }
            last = error;
        }
        Err(last)
    }

    async fn try_once(
        &self,
        http: &reqwest::Client,
        pin: &Pin,
        file: &Path,
        done: u64,
        all: u64,
    ) -> Result<(), FetchError> {
        let idle = self.pacing.idle_limit;
        let response = tokio::select! {
            () = self.cancel.cancelled() => return Err(FetchError::Cancelled),
            r = tokio::time::timeout(idle, http.get(&pin.url).send()) => r,
        };
        let mut response = match response {
            Err(_) => return Err(went_quiet()),
            Ok(Err(error)) => return Err(FetchError::Unreachable(transport(error))),
            Ok(Ok(response)) => response,
        };
        if response.status().is_redirection() {
            return Err(FetchError::Unreachable(
                "the server sent the download to an address that is not allowed".into(),
            ));
        }
        // A 403 or a 429 is a limit (a host's rate limit answers either),
        // not an address that is gone: it goes as a 5xx does.
        let limited = matches!(response.status().as_u16(), 403 | 429);
        if response.status().is_client_error() && !limited {
            return Err(FetchError::Refused {
                name: pin.name.to_owned(),
                status: response.status().as_u16(),
            });
        }
        if !response.status().is_success() {
            return Err(FetchError::Unreachable(format!(
                "the server answered {}",
                response.status().as_u16()
            )));
        }

        let mut out = tokio::fs::File::create(file)
            .await
            .map_err(|_| cannot_write())?;
        let mut hash = Sha256::new();
        let mut received: u64 = 0;
        loop {
            let chunk = tokio::select! {
                () = self.cancel.cancelled() => return Err(FetchError::Cancelled),
                c = tokio::time::timeout(idle, response.chunk()) => c,
            };
            match chunk {
                Err(_) => return Err(went_quiet()),
                Ok(Err(_)) => {
                    return Err(FetchError::Unreachable(format!(
                        "the download stopped after {received} of {} bytes",
                        pin.size
                    )));
                }
                Ok(Ok(None)) => break,
                Ok(Ok(Some(chunk))) => {
                    received = received.saturating_add(chunk.len() as u64);
                    if received > pin.size {
                        return Err(FetchError::NotTheFile);
                    }
                    hash.update(&chunk);
                    out.write_all(&chunk).await.map_err(|_| cannot_write())?;
                    self.show(done + received, all);
                }
            }
        }
        out.flush().await.map_err(|_| cannot_write())?;
        drop(out);
        if received != pin.size || hex(&hash.finalize()) != pin.sha256 {
            return Err(FetchError::NotTheFile);
        }
        Ok(())
    }
}

/// The client of the downloads: no key, no cookie, no referrer, the app's
/// `User-Agent`, and redirects followed only where `follows` takes them from
/// the pin's own address (the first of the chain).
fn client(version: &str) -> Result<reqwest::Client, FetchError> {
    reqwest::Client::builder()
        .redirect(Policy::custom(|attempt| {
            let allowed = attempt
                .previous()
                .first()
                .is_some_and(|pin| follows(pin, attempt.url()));
            if attempt.previous().len() >= REDIRECTS {
                attempt.error("too many redirects")
            } else if allowed {
                attempt.follow()
            } else {
                attempt.stop()
            }
        }))
        .referer(false)
        .user_agent(format!("lk-transcoder/{version}"))
        .build()
        .map_err(|_| FetchError::Unreachable("the download cannot start".into()))
}

fn went_quiet() -> FetchError {
    FetchError::Unreachable("the server sent no byte for too long".into())
}

fn cannot_write() -> FetchError {
    FetchError::Unpack("the tools cannot be written".into())
}

/// What a failure to send says, with no address and no cause's text.
fn transport(error: reqwest::Error) -> String {
    let error = error.without_url();
    if error.is_connect() {
        "the server could not be reached"
    } else if error.is_timeout() {
        "the server did not answer in time"
    } else if error.is_redirect() {
        "the server sent the download on too many times"
    } else {
        "the request failed"
    }
    .into()
}

/// `work` on a thread where blocking is allowed.
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, FetchError> + Send + 'static,
) -> Result<T, FetchError> {
    tokio::task::spawn_blocking(work)
        .await
        .unwrap_or_else(|_| Err(FetchError::Unpack("the unpacking stopped".into())))
}

/// One entry of a zip archive's central directory.
#[derive(Debug, Clone)]
struct Entry {
    name: String,
    method: u16,
    crc: u32,
    packed: u64,
    size: u64,
    offset: u64,
}

/// An entry the pin names, and where it goes.
#[derive(Debug, Clone)]
struct Chosen {
    entry: Entry,
    path: String,
}

fn u16_at(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([bytes[at], bytes[at + 1]])
}

fn u32_at(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

fn unreadable(pin: &Pin, why: impl std::fmt::Display) -> FetchError {
    FetchError::Unpack(format!("the archive of {} cannot be read: {why}", pin.name))
}

/// The entries of the archive at `file` (no Zip64, no encryption, every name
/// a path that stays inside), and of them those the pin names, each with the
/// path it goes to.
fn plan(pin: &Pin, file: &Path) -> Result<Vec<Chosen>, FetchError> {
    let entries = entries(pin, file)?;
    let mut chosen = Vec::new();
    for (from, to) in &pin.files {
        let folder = from.ends_with('/');
        let picked: Vec<&Entry> = entries
            .iter()
            .filter(|entry| {
                if folder {
                    entry.name.starts_with(from.as_str()) && !entry.name.ends_with('/')
                } else {
                    entry.name == *from
                }
            })
            .collect();
        if picked.is_empty() {
            return Err(FetchError::Unpack(format!(
                "the archive of {} has no {from}, which the lock names",
                pin.name
            )));
        }
        for entry in picked {
            let path = if folder {
                format!("{to}{}", &entry.name[from.len()..])
            } else {
                to.clone()
            };
            if !inside(&path) {
                return Err(FetchError::Unpack(format!(
                    "{path} of {} is not inside the tools",
                    pin.name
                )));
            }
            chosen.push(Chosen {
                entry: entry.clone(),
                path,
            });
        }
    }
    Ok(chosen)
}

/// The central directory of a zip archive, read from its end.
fn entries(pin: &Pin, path: &Path) -> Result<Vec<Entry>, FetchError> {
    let broken = |why: &str| unreadable(pin, why);
    let mut file = File::open(path).map_err(|_| broken("it cannot be opened"))?;
    let len = file
        .metadata()
        .map_err(|_| broken("it cannot be opened"))?
        .len();
    // The end record is 22 bytes, followed by a comment of at most 65535.
    let tail_len = len.min(22 + 0xffff);
    let mut tail = vec![0u8; tail_len as usize];
    file.seek(SeekFrom::Start(len - tail_len))
        .and_then(|_| file.read_exact(&mut tail))
        .map_err(|_| broken("it cannot be read"))?;
    let end = (0..=tail.len().saturating_sub(22))
        .rev()
        .find(|&at| tail.len() >= at + 22 && u32_at(&tail, at) == 0x0605_4b50)
        .ok_or_else(|| broken("it has no end of central directory"))?;
    let count = u16_at(&tail, end + 10);
    let size = u32_at(&tail, end + 12);
    let at = u32_at(&tail, end + 16);
    if count == 0xffff || size == 0xffff_ffff || at == 0xffff_ffff {
        return Err(broken("it is a Zip64 archive"));
    }
    if u64::from(at) + u64::from(size) > len {
        return Err(broken("its central directory is broken"));
    }
    let mut directory = vec![0u8; size as usize];
    file.seek(SeekFrom::Start(u64::from(at)))
        .and_then(|_| file.read_exact(&mut directory))
        .map_err(|_| broken("it cannot be read"))?;

    let mut list = Vec::with_capacity(usize::from(count));
    let mut pos = 0usize;
    for _ in 0..count {
        if pos + 46 > directory.len() || u32_at(&directory, pos) != 0x0201_4b50 {
            return Err(broken("its central directory is broken"));
        }
        let flags = u16_at(&directory, pos + 8);
        let name_len = usize::from(u16_at(&directory, pos + 28));
        let extra_len = usize::from(u16_at(&directory, pos + 30));
        let comment_len = usize::from(u16_at(&directory, pos + 32));
        let name_end = pos + 46 + name_len;
        if name_end > directory.len() {
            return Err(broken("its central directory is broken"));
        }
        let name = String::from_utf8_lossy(&directory[pos + 46..name_end]).into_owned();
        let (packed, size, offset) = (
            u32_at(&directory, pos + 20),
            u32_at(&directory, pos + 24),
            u32_at(&directory, pos + 42),
        );
        if flags & 1 != 0 {
            return Err(unreadable(pin, format!("{name} is encrypted")));
        }
        if [packed, size, offset].contains(&0xffff_ffff) {
            return Err(broken("it is a Zip64 archive"));
        }
        if !inside(&name) {
            return Err(unreadable(
                pin,
                format!("the entry {name} is a path that leaves its folder"),
            ));
        }
        list.push(Entry {
            name,
            method: u16_at(&directory, pos + 10),
            crc: u32_at(&directory, pos + 16),
            packed: u64::from(packed),
            size: u64::from(size),
            offset: u64::from(offset),
        });
        pos = name_end + extra_len + comment_len;
    }
    Ok(list)
}

/// Writes each chosen entry of the archive at `file` under `into`, streamed
/// and checked against its size and CRC; answers the files written.
fn unpack(
    pin: &Pin,
    file: &Path,
    chosen: &[Chosen],
    into: &Path,
    cancel: &CancellationToken,
) -> Result<Vec<ReadyFile>, FetchError> {
    let mut archive = File::open(file).map_err(|_| unreadable(pin, "it cannot be opened"))?;
    let mut written = Vec::with_capacity(chosen.len());
    for one in chosen {
        let size = write_entry(pin, &mut archive, &one.entry, &at(into, &one.path), cancel)?;
        written.push(ReadyFile {
            path: one.path.clone(),
            size,
        });
    }
    Ok(written)
}

fn write_entry(
    pin: &Pin,
    archive: &mut File,
    entry: &Entry,
    target: &Path,
    cancel: &CancellationToken,
) -> Result<u64, FetchError> {
    let broken = || unreadable(pin, format!("{} is broken", entry.name));
    let mut header = [0u8; 30];
    archive
        .seek(SeekFrom::Start(entry.offset))
        .and_then(|_| archive.read_exact(&mut header))
        .map_err(|_| broken())?;
    if u32_at(&header, 0) != 0x0403_4b50 {
        return Err(unreadable(
            pin,
            format!("{} has no local header", entry.name),
        ));
    }
    let skip = u64::from(u16_at(&header, 26)) + u64::from(u16_at(&header, 28));
    archive
        .seek(SeekFrom::Current(skip as i64))
        .map_err(|_| broken())?;
    let raw = Read::by_ref(archive).take(entry.packed);
    let mut reader: Box<dyn Read + '_> = match entry.method {
        0 => Box::new(raw),
        8 => Box::new(flate2::read::DeflateDecoder::new(raw)),
        other => {
            return Err(unreadable(
                pin,
                format!("{} uses compression {other}", entry.name),
            ));
        }
    };

    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent).map_err(|_| cannot_write())?;
    }
    let mut out = File::create(target).map_err(|_| cannot_write())?;
    let mut crc = crc32fast::Hasher::new();
    let mut written: u64 = 0;
    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        if cancel.is_cancelled() {
            return Err(FetchError::Cancelled);
        }
        let n = reader.read(&mut buffer).map_err(|_| broken())?;
        if n == 0 {
            break;
        }
        written += n as u64;
        if written > entry.size {
            return Err(unreadable(
                pin,
                format!("{} is larger than it says", entry.name),
            ));
        }
        crc.update(&buffer[..n]);
        out.write_all(&buffer[..n]).map_err(|_| cannot_write())?;
    }
    out.flush().map_err(|_| cannot_write())?;
    if written != entry.size || crc.finalize() != entry.crc {
        return Err(unreadable(
            pin,
            format!("{} does not match its CRC", entry.name),
        ));
    }
    Ok(written)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_are_found_as_encoders_are() {
        let tonemap =
            " .S tonemap           V->V       Conversion to/from different dynamic ranges.";
        let zscale =
            " .S zscale            V->V       Apply resizing, colorspace and bit depth conversion.";
        let both = format!(" T.. = Timeline support\n{tonemap}\n{zscale}\n");
        assert_eq!(first_missing(&both, &TONE_MAPPING), None);
        assert_eq!(
            first_missing(&format!("{tonemap}\n"), &TONE_MAPPING),
            Some("zscale".to_owned())
        );
        assert_eq!(
            first_missing(&format!("{zscale}\n"), &TONE_MAPPING),
            Some("tonemap".to_owned())
        );
        // A name is the whole second field.
        assert_eq!(
            first_missing(" .S zscale_cuda  V->V ...\n", &TONE_MAPPING),
            Some("zscale".to_owned())
        );
    }

    #[test]
    fn paths_that_leave_or_that_windows_refuses() {
        for fine in [
            "a",
            "a/b.exe",
            "vips/bin/",
            "licences/ffmpeg/LICENSE",
            "console.txt",
            "com10",
            "nul-ish",
        ] {
            assert!(inside(fine), "{fine}");
        }
        for refused in [
            "",
            "/abs",
            "../x",
            "a/../../x",
            "a//b",
            "./a",
            "a\\b",
            "C:/x",
            "a/b:c",
            "a.",
            "a ",
            "CON",
            "con.txt",
            "a/Nul",
            "COM1",
            "lpt9.log",
            "com¹",
            "a\0b",
            "CONIN$",
            "a/conout$.txt",
            "Clock$",
        ] {
            assert!(!inside(refused), "{refused}");
        }
    }

    #[test]
    fn plain_http_only_beside_a_loopback_pin() {
        let url = |text: &str| url::Url::parse(text).unwrap();
        let https = url("https://github.com/a/b.zip");
        let loopback = url("http://127.0.0.1:9/b.zip");
        for fine in [&https, &loopback, &url("http://[::1]:9/b.zip")] {
            assert!(pin_allowed(fine), "{fine}");
        }
        for refused in [
            "http://localhost:9/b.zip",
            "http://github.com/b.zip",
            "http://127.0.0.1.example.com/b.zip",
            "ftp://127.0.0.1/b.zip",
            "file:///b.zip",
        ] {
            assert!(!pin_allowed(&url(refused)), "{refused}");
        }

        assert!(follows(&https, &url("https://objects.example.com/b")));
        assert!(!follows(&https, &url("http://127.0.0.1:9/b")));
        assert!(!follows(&https, &url("http://[::1]:9/b")));
        assert!(!follows(&https, &url("http://example.com/b")));
        assert!(follows(&loopback, &url("http://127.0.0.1:10/b")));
        assert!(follows(&loopback, &url("https://example.com/b")));
        assert!(!follows(&loopback, &url("http://localhost:10/b")));
        assert!(!follows(&loopback, &url("http://example.com/b")));
    }

    #[tokio::test]
    async fn a_rename_is_tried_again_for_a_while() {
        let dir = tempfile::tempdir().unwrap();
        let from = dir.path().join("from");
        std::fs::create_dir(&from).unwrap();
        // The folder it goes into comes only after a while, as a file an
        // antivirus held is let go.
        let later = dir.path().join("later");
        let to = later.join("to");
        let made = tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(400)).await;
            std::fs::create_dir(&later).unwrap();
        });
        let cancel = CancellationToken::new();
        assert!(
            rename_with(&Renames::default(), &from, &to, &cancel)
                .await
                .is_ok()
        );
        made.await.unwrap();
        assert!(to.is_dir());

        let started = std::time::Instant::now();
        let never = rename_with(
            &Renames::default(),
            &dir.path().join("none"),
            &dir.path().join("x"),
            &cancel,
        )
        .await;
        assert!(matches!(never, Err(RenameFailed::Failed)));
        assert!(started.elapsed() >= RENAME_WAIT * (RENAME_TRIES - 1));
    }

    #[tokio::test]
    async fn a_cancel_ends_a_rename_that_is_being_retried() {
        let dir = tempfile::tempdir().unwrap();
        let from = dir.path().join("from");
        std::fs::create_dir(&from).unwrap();
        // The rename keeps failing until its folder comes, after the cancel:
        // a try after the cancel would succeed, and must not be made.
        let later = dir.path().join("later");
        let to = later.join("to");
        let cancel = CancellationToken::new();
        let stop = cancel.clone();
        let made = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(100)).await;
            stop.cancel();
            tokio::time::sleep(Duration::from_millis(300)).await;
            std::fs::create_dir(&later).unwrap();
        });
        // Tries enough for four minutes: the bound below, generous for a
        // loaded machine, is met only because the cancel ends them.
        let renames = Renames {
            tries: 1000,
            ..Renames::default()
        };
        let started = std::time::Instant::now();
        let renamed = rename_with(&renames, &from, &to, &cancel).await;
        assert!(
            matches!(renamed, Err(RenameFailed::Cancelled)),
            "{renamed:?}"
        );
        assert!(started.elapsed() < Duration::from_secs(20));
        made.await.unwrap();
        assert!(from.is_dir());
        assert!(!to.exists());
    }

    #[test]
    fn the_data_folder_of_a_download() {
        let data = Path::new("data");
        let tools = Tools::in_dir(&home(data));
        assert_eq!(data_dir_of(&tools.vips), Some(data));
        assert_eq!(data_dir_of(&tools.ffmpeg), Some(data));
        assert_eq!(data_dir_of(Path::new("mine/ffmpeg.exe")), None);
    }
}
