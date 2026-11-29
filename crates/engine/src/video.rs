//! The video job: what ffprobe says of a video, and the refusal of every file
//! outside the input the app takes (an MP4 or MOV of one H.264 or HEVC
//! stream, 8 bits and 4:2:0, neither PQ nor HLG nor Dolby Vision, with no
//! audio or one AAC stream).

use std::ffi::OsString;
use std::path::Path;
use std::time::Duration;

use serde::Deserialize;
use tokio_util::sync::CancellationToken;

use crate::api::Codec;
use crate::error::JobError;
use crate::tools::{Tools, run};

const UNREADABLE: &str = "Not a video the app can read";
/// How long one run of ffprobe may take.
pub const PROBE_LIMIT: Duration = Duration::from_secs(2 * 60);
/// The longest side ffprobe's answer may claim.
const MAX_SIDE: u64 = 65535;
/// The most characters of the file's own text a refusal's detail quotes.
const QUOTED_CHARS: usize = 40;

/// What ffprobe says of a video, its sides as stored.
#[derive(Debug, Clone, PartialEq)]
pub struct VideoFacts {
    pub width: u32,
    pub height: u32,
    /// 0, 90, 180 or 270: how far the picture is turned, clockwise, for display.
    /// A display matrix may also mirror the picture, which these facts do not
    /// carry: the encode keeps the source's own matrix and never writes a
    /// rotation of its own from this value.
    pub rotation: u16,
    pub codec: Codec,
    /// `yuv420p` or `yuvj420p`.
    pub pixel_format: String,
    pub range: Option<String>,
    pub primaries: Option<String>,
    pub transfer: Option<String>,
    pub matrix: Option<String>,
    pub has_audio: bool,
    /// Seconds, more than 0: the container's, which for a MOV whose audio or
    /// data track outlasts the video is that longest track's.
    pub duration: f64,
}

/// The part of ffprobe's answer the app reads; any other field is ignored.
/// A field of another type than ffprobe gives makes the answer unreadable.
#[derive(Deserialize)]
struct Answer {
    #[serde(default)]
    streams: Vec<Stream>,
    format: Option<Format>,
}

#[derive(Deserialize)]
struct Format {
    format_name: Option<String>,
    /// ffprobe writes it as a string of a decimal number.
    duration: Option<String>,
}

#[derive(Deserialize)]
struct Stream {
    codec_type: Option<String>,
    codec_name: Option<String>,
    width: Option<u64>,
    height: Option<u64>,
    pix_fmt: Option<String>,
    color_range: Option<String>,
    color_primaries: Option<String>,
    color_transfer: Option<String>,
    color_space: Option<String>,
    disposition: Option<Disposition>,
    #[serde(default)]
    side_data_list: Vec<SideData>,
    tags: Option<Tags>,
}

#[derive(Deserialize)]
struct Disposition {
    attached_pic: Option<i64>,
}

#[derive(Deserialize)]
struct SideData {
    side_data_type: Option<String>,
    rotation: Option<f64>,
}

#[derive(Deserialize)]
struct Tags {
    rotate: Option<String>,
}

impl Stream {
    fn is(&self, kind: &str) -> bool {
        self.codec_type.as_deref() == Some(kind)
    }

    /// A video stream that is not a cover picture.
    fn is_video(&self) -> bool {
        self.is("video")
            && self
                .disposition
                .as_ref()
                .and_then(|d| d.attached_pic)
                .unwrap_or(0)
                != 1
    }

    fn side_data(&self, kind: &str) -> Option<&SideData> {
        self.side_data_list
            .iter()
            .find(|d| d.side_data_type.as_deref() == Some(kind))
    }
}

fn unreadable() -> JobError {
    JobError::Unsupported(UNREADABLE.to_owned())
}

/// The file's own text as a refusal quotes it: only `[A-Za-z0-9_,.-]`, at
/// most 40 characters of it.
fn quoted(text: &str) -> String {
    let plain: String = text
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | ',' | '.' | '-'))
        .take(QUOTED_CHARS)
        .collect();
    if plain.is_empty() {
        "unknown".to_owned()
    } else {
        plain
    }
}

/// A colour value: none when absent or `unknown`.
fn colour(value: &Option<String>) -> Option<String> {
    value
        .as_deref()
        .filter(|v| !v.is_empty() && *v != "unknown")
        .map(quoted)
}

/// The bits of each sample that a pixel format names, when it names 10 or
/// more: `yuv420p10le` is 10, `p010le` 10, `p216le` 16.
fn high_bits(pixel_format: &str) -> Option<u32> {
    let bytes = pixel_format.as_bytes();
    bytes.iter().enumerate().find_map(|(i, &b)| {
        if b != b'p' {
            return None;
        }
        let digits: String = bytes[i + 1..]
            .iter()
            .take_while(|d| d.is_ascii_digit())
            .map(|&d| char::from(d))
            .collect();
        // `p010`, `p210`, `p410`: the first digit is the sampling.
        let bits = match digits.len() {
            2 => &digits[..],
            3 => &digits[1..],
            _ => return None,
        };
        bits.parse::<u32>().ok().filter(|&n| n >= 10)
    })
}

/// How far off a quarter a turn may be, in degrees: float noise.
const TURN_NOISE: f64 = 0.01;

/// A clockwise turn in 0..360 as 0, 90, 180 or 270; a turn that is not a
/// quarter is refused, named in whole degrees.
fn quarter(degrees: f64) -> Result<u16, JobError> {
    if !degrees.is_finite() {
        return Err(unreadable());
    }
    let degrees = degrees.rem_euclid(360.0);
    let quarters = (degrees / 90.0).round();
    if (degrees - quarters * 90.0).abs() > TURN_NOISE {
        return Err(JobError::Unsupported(format!(
            "Rotation {} degrees",
            degrees.round()
        )));
    }
    Ok(quarters.rem_euclid(4.0) as u16 * 90)
}

/// The clockwise turn as ffprobe wrote it: a display matrix's `rotation` is
/// anticlockwise, the older tag `rotate` clockwise. Not yet a quarter.
fn turn(video: &Stream) -> Result<f64, JobError> {
    if let Some(matrix) = video.side_data("Display Matrix")
        && let Some(anticlockwise) = matrix.rotation
    {
        return Ok(-anticlockwise);
    }
    match video.tags.as_ref().and_then(|t| t.rotate.as_deref()) {
        Some(tag) => tag.trim().parse::<f64>().map_err(|_| unreadable()),
        None => Ok(0.0),
    }
}

fn side(value: Option<u64>) -> Result<u32, JobError> {
    value
        .filter(|v| (1..=MAX_SIDE).contains(v))
        .map(|v| v as u32)
        .ok_or_else(unreadable)
}

/// Reads what ffprobe answered. Err(Unsupported("Not a video the app can
/// read")) when it is not that JSON; otherwise the refusal of the first rule
/// the file breaks, naming what was found.
pub fn read_probe(json: &str) -> Result<VideoFacts, JobError> {
    let answer: Answer = serde_json::from_str(json).map_err(|_| unreadable())?;
    let format = answer.format.as_ref().ok_or_else(unreadable)?;
    let videos: Vec<&Stream> = answer.streams.iter().filter(|s| s.is_video()).collect();
    let video = *videos.first().ok_or_else(unreadable)?;

    let refuse = |detail: String| Err(JobError::Unsupported(detail));
    let format_name = format.format_name.as_deref().ok_or_else(unreadable)?;
    if !format_name.split(',').any(|f| f == "mp4" || f == "mov") {
        return refuse(format!("Not an MP4 or MOV file ({})", quoted(format_name)));
    }
    // Only an MP4 or MOV is read further.
    let width = side(video.width)?;
    let height = side(video.height)?;
    let duration = format
        .duration
        .as_deref()
        .and_then(|d| d.trim().parse::<f64>().ok())
        .filter(|d| d.is_finite() && *d > 0.0)
        .ok_or_else(unreadable)?;
    let turn = turn(video)?;
    if videos.len() > 1 {
        return refuse(format!("{} video streams", videos.len()));
    }
    let codec_name = video.codec_name.as_deref().ok_or_else(unreadable)?;
    let codec = match codec_name {
        "h264" => Codec::H264,
        "hevc" => Codec::Hevc,
        other => return refuse(format!("Video codec {}", quoted(other))),
    };
    let rotation = quarter(turn)?;
    if video.side_data("DOVI configuration record").is_some() {
        return refuse("Dolby Vision video".to_owned());
    }
    match video.color_transfer.as_deref() {
        Some("smpte2084") => return refuse("HDR video (PQ)".to_owned()),
        Some("arib-std-b67") => return refuse("HDR video (HLG)".to_owned()),
        _ => {}
    }
    let pixel_format = video.pix_fmt.as_deref().ok_or_else(unreadable)?;
    if let Some(bits) = high_bits(pixel_format) {
        return refuse(format!("{bits}-bit video"));
    }
    if !matches!(pixel_format, "yuv420p" | "yuvj420p") {
        return refuse(format!("Pixel format {}", quoted(pixel_format)));
    }
    let audio: Vec<&Stream> = answer.streams.iter().filter(|s| s.is("audio")).collect();
    if audio.len() > 1 {
        return refuse(format!("{} audio streams", audio.len()));
    }
    if let Some(stream) = audio.first() {
        let name = stream.codec_name.as_deref().ok_or_else(unreadable)?;
        if name != "aac" {
            return refuse(format!("Audio codec {}", quoted(name)));
        }
    }

    Ok(VideoFacts {
        width,
        height,
        rotation,
        codec,
        pixel_format: pixel_format.to_owned(),
        range: colour(&video.color_range),
        primaries: colour(&video.color_primaries),
        transfer: colour(&video.color_transfer),
        matrix: colour(&video.color_space),
        has_audio: !audio.is_empty(),
        duration,
    })
}

/// A relative path is given a `./`, so that ffprobe never takes it for an
/// option or a protocol.
fn input_arg(path: &Path) -> OsString {
    if path.is_relative() {
        Path::new(".").join(path).into_os_string()
    } else {
        path.as_os_str().to_owned()
    }
}

/// What the probe asks ffprobe for: only the fields `read_probe` reads, so
/// that no tag of the file (which may be megabytes) makes the answer longer
/// than what `run` keeps.
const ENTRIES: &str = "format=format_name,duration\
    :stream=codec_type,codec_name,width,height,pix_fmt,\
    color_range,color_primaries,color_transfer,color_space\
    :stream_disposition=attached_pic\
    :stream_tags=rotate\
    :stream_side_data=side_data_type,rotation";

/// One run of `ffprobe -v error -print_format json -show_entries <ENTRIES>
/// <file>`, read by `read_probe`. ffprobe failing is a file the app cannot read.
pub async fn probe(
    tools: &Tools,
    file: &Path,
    cancel: &CancellationToken,
) -> Result<VideoFacts, JobError> {
    let mut args: Vec<OsString> = [
        "-v",
        "error",
        "-print_format",
        "json",
        "-show_entries",
        ENTRIES,
    ]
    .map(OsString::from)
    .to_vec();
    args.push(input_arg(file));
    let ran = run(&tools.ffprobe, &args, cancel, PROBE_LIMIT).await?;
    if !ran.ok {
        return Err(unreadable());
    }
    read_probe(&ran.stdout)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bits_are_read_from_the_pixel_format() {
        assert_eq!(high_bits("yuv420p"), None);
        assert_eq!(high_bits("yuvj420p"), None);
        assert_eq!(high_bits("yuv420p10le"), Some(10));
        assert_eq!(high_bits("yuv444p12be"), Some(12));
        assert_eq!(high_bits("gbrp16le"), Some(16));
        assert_eq!(high_bits("p010le"), Some(10));
        assert_eq!(high_bits("p216le"), Some(16));
        assert_eq!(high_bits("yuv420p9le"), None);
        assert_eq!(high_bits("nv12"), None);
    }

    #[test]
    fn a_quote_is_plain_and_short() {
        assert_eq!(quoted("matroska,webm"), "matroska,webm");
        assert_eq!(quoted("a b\n<c>/d:e"), "abcde");
        assert_eq!(quoted(&"y".repeat(99)), "y".repeat(40));
        assert_eq!(quoted("é ü"), "unknown");
    }
}
