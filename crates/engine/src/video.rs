//! The video job: what ffprobe says of a video, the refusal of every file
//! outside the input the app takes (an MP4 or MOV of one H.264 or HEVC
//! stream, 8 bits and 4:2:0, neither PQ nor HLG nor Dolby Vision, with no
//! audio or one AAC stream), the encode at the recipe's size and quality, and
//! the check of its result.

use std::ffi::OsString;
use std::path::Path;
use std::time::Duration;

use serde::Deserialize;
use tokio_util::sync::CancellationToken;

use crate::api::{Codec, VideoSettings};
use crate::error::JobError;
use crate::image::{Leftovers, Made};
use crate::size::fit;
use crate::tools::{Tools, last_line, run, run_lines};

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
    /// Seconds, more than 0: the video stream's own, when ffprobe gives one.
    pub video_duration: Option<f64>,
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
    tags: Option<FormatTags>,
}

#[derive(Deserialize)]
struct FormatTags {
    major_brand: Option<String>,
}

#[derive(Deserialize)]
struct Stream {
    codec_type: Option<String>,
    codec_name: Option<String>,
    width: Option<u64>,
    height: Option<u64>,
    pix_fmt: Option<String>,
    /// `<width>:<height>` of one pixel; `0:1` when unknown.
    sample_aspect_ratio: Option<String>,
    /// As the format's.
    duration: Option<String>,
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

/// None when a sample aspect ratio is square (`1:1`, or `0:1`, unknown);
/// otherwise the ratio as a refusal names it.
fn not_square(ratio: &str) -> Option<String> {
    let numbers = ratio
        .split_once(':')
        .and_then(|(w, h)| Some((w.parse::<u64>().ok()?, h.parse::<u64>().ok()?)));
    match numbers {
        Some((0, _)) => None,
        Some((w, h)) if w == h => None,
        Some((w, h)) => Some(format!("{w}:{h}")),
        None => Some(quoted(ratio)),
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

/// A duration as ffprobe writes it: none unless it is a number more than 0.
fn seconds(value: Option<&str>) -> Option<f64> {
    value
        .and_then(|d| d.trim().parse::<f64>().ok())
        .filter(|d| d.is_finite() && *d > 0.0)
}

/// A side of at least 2: a side of 1 could only be enlarged to an even one.
fn side(value: Option<u64>) -> Result<u32, JobError> {
    value
        .filter(|v| (2..=MAX_SIDE).contains(v))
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
    let duration = seconds(format.duration.as_deref()).ok_or_else(unreadable)?;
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
    if let Some(ratio) = video.sample_aspect_ratio.as_deref().and_then(not_square) {
        return refuse(format!("Pixels that are not square ({ratio})"));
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
        video_duration: seconds(video.duration.as_deref()),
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
    :stream=codec_type,codec_name,width,height,pix_fmt,sample_aspect_ratio,duration,\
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

/// How long one encode may take: a long film on a slow PC must still finish.
pub const ENCODE_LIMIT: Duration = Duration::from_secs(12 * 60 * 60);

/// What encodes a video. Only `Software` is used yet: the GPU encoders are
/// given arguments of their own with the trial that finds them, and until
/// then `encode_args` gives each of them the software arguments.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Encoder {
    Software,
    Nvenc,
    Qsv,
    Amf,
}

/// round(51 − 0.4 × quality), plus 4 for HEVC, held between 0 and 51.
pub fn rate_factor(codec: Codec, quality: u8) -> u8 {
    let factor = (51.0 - 0.4 * f64::from(quality)).round();
    let factor = match codec {
        Codec::H264 => factor,
        Codec::Hevc => factor + 4.0,
    };
    factor.clamp(0.0, 51.0) as u8
}

/// A quarter turn swaps the sides: `(width, height)` as stored becomes the
/// sides as displayed, and back.
fn turn_sides(rotation: u16, (width, height): (u32, u32)) -> (u32, u32) {
    if matches!(rotation, 90 | 270) {
        (height, width)
    } else {
        (width, height)
    }
}

/// The stored size to encode at: fit() on the displayed size, each side rounded down to even, at least 2, turned back.
pub fn video_target(facts: &VideoFacts, settings: &VideoSettings) -> (u32, u32) {
    let (width, height) = turn_sides(facts.rotation, (facts.width, facts.height));
    let (width, height) = fit(width, height, settings.max_width, settings.max_height);
    let even = |n: u32| (n & !1).max(2);
    turn_sides(facts.rotation, (even(width), even(height)))
}

fn push(args: &mut Vec<OsString>, words: &[&str]) {
    args.extend(words.iter().map(OsString::from));
}

/// Every argument of one encode, the program's name left out. `0:V:0` is the
/// first video stream that is not a cover picture, as the probe reads it
/// (`0:v:0` would take a cover listed first). The pixels are
/// left as stored (`-noautorotate`) and the source's display matrix goes with
/// the stream; every frame keeps its time; the audio is copied; the
/// container's tags are kept; data streams, subtitles and chapters are
/// dropped; the index goes first. Only numbers and fixed words of the recipe
/// are used, never its text.
pub fn encode_args(
    facts: &VideoFacts,
    settings: &VideoSettings,
    target: (u32, u32),
    encoder: Encoder,
    source: &Path,
    out: &Path,
) -> Vec<OsString> {
    // Each GPU encoder is given its own arguments with the trial that finds it.
    let _ = encoder;
    let mut args = Vec::new();
    push(
        &mut args,
        &["-hide_banner", "-nostdin", "-y", "-noautorotate", "-i"],
    );
    args.push(input_arg(source));
    push(
        &mut args,
        &[
            "-map",
            "0:V:0",
            "-map",
            "0:a:0?",
            "-dn",
            "-sn",
            "-map_chapters",
            "-1",
            "-map_metadata",
            "0",
        ],
    );
    if target != (facts.width, facts.height) {
        let scale = format!("scale={}:{}:flags=lanczos", target.0, target.1);
        push(&mut args, &["-vf", &scale]);
    }
    let crf = rate_factor(settings.codec, settings.quality).to_string();
    match settings.codec {
        Codec::H264 => push(
            &mut args,
            &["-c:v", "libx264", "-preset", "medium", "-crf", &crf],
        ),
        Codec::Hevc => push(
            &mut args,
            &[
                "-c:v", "libx265", "-preset", "medium", "-crf", &crf, "-tag:v", "hvc1",
            ],
        ),
    }
    push(&mut args, &["-pix_fmt", &facts.pixel_format]);
    let colours = [
        ("-color_range", &facts.range),
        ("-color_primaries", &facts.primaries),
        ("-color_trc", &facts.transfer),
        ("-colorspace", &facts.matrix),
    ];
    for (name, value) in colours {
        if let Some(value) = value {
            push(&mut args, &[name, value]);
        }
    }
    push(
        &mut args,
        &[
            "-fps_mode",
            "passthrough",
            "-enc_time_base",
            "demux",
            "-c:a",
            "copy",
            "-movflags",
            "+faststart+use_metadata_tags",
            "-write_tmcd",
            "0",
            "-progress",
            "pipe:1",
            "-nostats",
        ],
    );
    args.push(input_arg(out));
    args
}

/// The source's duration that a result is held to: the video stream's own
/// where ffprobe gives one, else the container's.
fn source_duration(facts: &VideoFacts) -> f64 {
    facts.video_duration.unwrap_or(facts.duration)
}

/// How far a result's duration may be from its source's: one second, or a
/// tenth of the source's when that is less, never under a tenth of a second.
/// (An encrypted MP4 probes as plain H.264 and encodes to half its length.)
fn tolerance(source: f64) -> f64 {
    (source / 10.0).clamp(0.1, 1.0)
}

/// What `check_result` asks ffprobe of the result.
const RESULT_ENTRIES: &str = "format=format_name,duration\
    :format_tags=major_brand\
    :stream=codec_type,codec_name,width,height,duration\
    :stream_disposition=attached_pic\
    :stream_side_data=side_data_type,rotation";

const NOT_WHOLE: &str = "The result is not the whole video";
const NOT_ASKED: &str = "The result is not what the recipe asks";

fn not_whole(what: impl std::fmt::Display) -> JobError {
    JobError::Encoder(format!("{NOT_WHOLE}: {what}"))
}

fn not_asked(what: impl std::fmt::Display) -> JobError {
    JobError::Encoder(format!("{NOT_ASKED}: {what}"))
}

/// Probes `out` and compares it with the source's facts, the recipe and the
/// target: an MP4 with one video stream of the target size, in the codec
/// asked for, with the source's rotation, as displayed inside the recipe's
/// limits and no larger than the source, of the source's duration (see
/// `tolerance`), with an audio stream when the source had one. Otherwise
/// `Encoder`, naming the first thing that differs.
pub async fn check_result(
    tools: &Tools,
    out: &Path,
    facts: &VideoFacts,
    settings: &VideoSettings,
    target: (u32, u32),
    cancel: &CancellationToken,
) -> Result<(), JobError> {
    let mut args: Vec<OsString> = Vec::new();
    push(
        &mut args,
        &[
            "-v",
            "error",
            "-print_format",
            "json",
            "-show_entries",
            RESULT_ENTRIES,
        ],
    );
    args.push(input_arg(out));
    let ran = run(&tools.ffprobe, &args, cancel, PROBE_LIMIT).await?;
    let answer: Answer = serde_json::from_str(&ran.stdout)
        .ok()
        .filter(|_| ran.ok)
        .ok_or_else(|| not_whole("it cannot be read"))?;
    let format = answer
        .format
        .as_ref()
        .ok_or_else(|| not_whole("it cannot be read"))?;

    let family = format.format_name.as_deref().unwrap_or("");
    let brand = format
        .tags
        .as_ref()
        .and_then(|t| t.major_brand.as_deref())
        .unwrap_or("")
        .trim();
    if !family.split(',').any(|f| f == "mp4") {
        return Err(not_whole(format!("not an MP4 ({})", quoted(family))));
    }
    // The MP4 and the MOV demuxer are one; a MOV is told by its brand.
    if brand == "qt" {
        return Err(not_whole("a MOV, not an MP4"));
    }
    let videos: Vec<&Stream> = answer.streams.iter().filter(|s| s.is_video()).collect();
    let video = match videos[..] {
        [] => return Err(not_whole("no video stream")),
        [one] => one,
        _ => return Err(not_whole(format!("{} video streams", videos.len()))),
    };
    let asked = match settings.codec {
        Codec::H264 => "h264",
        Codec::Hevc => "hevc",
    };
    let codec = video.codec_name.as_deref().unwrap_or("");
    if codec != asked {
        return Err(not_asked(format!("{}, not {asked}", quoted(codec))));
    }
    let side = |n: Option<u64>| n.and_then(|n| u32::try_from(n).ok()).unwrap_or(0);
    let stored = (side(video.width), side(video.height));
    if stored != target {
        return Err(not_whole(format!(
            "{} by {}, not {} by {}",
            stored.0, stored.1, target.0, target.1
        )));
    }
    let rotation = turn(video)
        .and_then(quarter)
        .map_err(|_| not_whole("its rotation cannot be read"))?;
    if rotation != facts.rotation {
        return Err(not_whole(format!(
            "turned {rotation} degrees, not {}",
            facts.rotation
        )));
    }
    let shown = turn_sides(rotation, stored);
    let source = turn_sides(facts.rotation, (facts.width, facts.height));
    // `fit` takes a limit of 0 as 1.
    let limits = (settings.max_width.max(1), settings.max_height.max(1));
    if shown.0 > limits.0 || shown.1 > limits.1 {
        return Err(not_asked(format!(
            "{} by {} as displayed, outside {} by {}",
            shown.0, shown.1, limits.0, limits.1
        )));
    }
    if shown.0 > source.0 || shown.1 > source.1 {
        return Err(not_asked(format!(
            "{} by {} as displayed, larger than the source's {} by {}",
            shown.0, shown.1, source.0, source.1
        )));
    }
    let expected = source_duration(facts);
    let lasts = seconds(video.duration.as_deref())
        .or_else(|| seconds(format.duration.as_deref()))
        .ok_or_else(|| not_whole("it has no duration"))?;
    if (lasts - expected).abs() > tolerance(expected) {
        return Err(not_whole(format!(
            "it lasts {lasts:.2} seconds, the source {expected:.2}"
        )));
    }
    if facts.has_audio && !answer.streams.iter().any(|s| s.is("audio")) {
        return Err(not_whole("no audio stream"));
    }
    Ok(())
}

/// The share of the encode done, from a line of `-progress`: `out_time_us=`
/// and the microseconds of the result written so far, against the source's
/// duration in seconds.
fn progress_of(line: &str, total: f64) -> Option<f32> {
    let micros: f64 = line.strip_prefix("out_time_us=")?.trim().parse().ok()?;
    let share = micros / 1e6 / total;
    share.is_finite().then(|| share.clamp(0.0, 1.0) as f32)
}

/// One video job: the probe, the target, one software encode to
/// `work/out.mp4`, and `check_result`. Only `out.mp4` is ever written, and
/// it is left only on success. `gpu` is not used yet. progress is called
/// with 0.0 to 1.0.
pub async fn make_video(
    tools: &Tools,
    source: &Path,
    settings: &VideoSettings,
    gpu: Option<Encoder>,
    work: &Path,
    progress: &(dyn Fn(f32) + Sync),
    cancel: &CancellationToken,
) -> Result<Made, JobError> {
    let _ = gpu;
    let facts = probe(tools, source, cancel).await?;
    let target = video_target(&facts, settings);
    let out = work.join("out.mp4");
    let mut leftovers = Leftovers(vec![out.clone()]);

    let args = encode_args(&facts, settings, target, Encoder::Software, source, &out);
    let total = source_duration(&facts);
    let on_line = |line: &str| {
        if let Some(share) = progress_of(line, total) {
            progress(share);
        }
    };
    let ran = run_lines(&tools.ffmpeg, &args, cancel, ENCODE_LIMIT, &on_line).await?;
    if !ran.ok {
        let line = last_line(&ran.stderr);
        return Err(JobError::Encoder(if line.is_empty() {
            "ffmpeg failed and said nothing".to_owned()
        } else {
            line
        }));
    }
    check_result(tools, &out, &facts, settings, target, cancel).await?;
    let size = std::fs::metadata(&out)
        .map_err(|e| JobError::Encoder(format!("Cannot read the result: {e}")))?
        .len();
    let (width, height) = turn_sides(facts.rotation, target);
    progress(1.0);
    leftovers.0.clear();
    Ok(Made {
        path: out,
        size,
        content_type: "video/mp4",
        width,
        height,
    })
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
    fn the_duration_may_differ_by_a_tenth_up_to_a_second() {
        // One second, or a tenth of the source when that is less, never under
        // a tenth of a second.
        assert_eq!(tolerance(60.0), 1.0);
        assert_eq!(tolerance(10.0), 1.0);
        assert_eq!(tolerance(2.0), 0.2);
        assert_eq!(tolerance(0.5), 0.1);
    }

    #[test]
    fn progress_is_read_from_the_tools_lines() {
        assert_eq!(progress_of("out_time_us=500000", 2.0), Some(0.25));
        assert_eq!(progress_of("out_time_us=2005333", 2.0), Some(1.0));
        assert_eq!(progress_of("out_time_us=-23220", 2.0), Some(0.0));
        assert_eq!(progress_of("out_time_us=N/A", 2.0), None);
        assert_eq!(progress_of("out_time_ms=500000", 2.0), None);
        assert_eq!(progress_of("progress=end", 2.0), None);
    }

    #[test]
    fn a_quote_is_plain_and_short() {
        assert_eq!(quoted("matroska,webm"), "matroska,webm");
        assert_eq!(quoted("a b\n<c>/d:e"), "abcde");
        assert_eq!(quoted(&"y".repeat(99)), "y".repeat(40));
        assert_eq!(quoted("é ü"), "unknown");
    }
}
