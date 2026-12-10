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

use crate::api::SourceKind;
use crate::error::JobError;
use crate::settings::JobLimits;
use crate::tools::{Tools, run};
use crate::video::input_arg;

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
