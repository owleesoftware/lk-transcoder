//! The video job: what ffprobe says of a video, the refusal of every file
//! outside the input the app takes (an MP4 or MOV of one H.264 or HEVC
//! stream, 8 bits and 4:2:0, progressive, neither PQ nor HLG nor Dolby
//! Vision, with no audio or one AAC stream), the encode at the recipe's size and quality, and
//! the check of its result.

use std::ffi::OsString;
use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

use crate::api::{Codec, Metadata, VideoSettings};
use crate::error::JobError;
use crate::image::{Leftovers, Made};
use crate::job::without_data_dir;
use crate::settings::JobLimits;
use crate::size::fit;
use crate::tools::{TOO_LONG, Tools, cut_line, first_line, run, run_lines};

const UNREADABLE: &str = "not a video the app can read";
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
    /// `progressive`, `tt`, `bb`, `tb`, `bt` or `unknown`.
    field_order: Option<String>,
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
pub(crate) fn quoted(text: &str) -> String {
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
            "rotation {} degrees",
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
        return refuse(format!("not an MP4 or MOV file ({})", quoted(format_name)));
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
        other => return refuse(format!("video codec {}", quoted(other))),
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
        return refuse(format!("pixel format {}", quoted(pixel_format)));
    }
    if let Some(ratio) = video.sample_aspect_ratio.as_deref().and_then(not_square) {
        return refuse(format!("pixels that are not square ({ratio})"));
    }
    // Two fields to a frame: encoded as progressive, the combing would be
    // baked into every frame, or the fields blended when scaled.
    if matches!(
        video.field_order.as_deref(),
        Some("tt" | "bb" | "tb" | "bt")
    ) {
        return refuse("interlaced video".to_owned());
    }
    let audio: Vec<&Stream> = answer.streams.iter().filter(|s| s.is("audio")).collect();
    if audio.len() > 1 {
        return refuse(format!("{} audio streams", audio.len()));
    }
    if let Some(stream) = audio.first() {
        let name = stream.codec_name.as_deref().ok_or_else(unreadable)?;
        if name != "aac" {
            return refuse(format!("audio codec {}", quoted(name)));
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
    :stream=codec_type,codec_name,width,height,pix_fmt,sample_aspect_ratio,field_order,\
    duration,color_range,color_primaries,color_transfer,color_space\
    :stream_disposition=attached_pic\
    :stream_tags=rotate\
    :stream_side_data=side_data_type,rotation";

/// One run of `ffprobe -v error -print_format json -show_entries <ENTRIES>
/// <file>`, read by `read_probe`. ffprobe failing is a file the app cannot
/// read. The run may take `limit`, or as long as it takes without one.
pub async fn probe(
    tools: &Tools,
    file: &Path,
    cancel: &CancellationToken,
    limit: Option<Duration>,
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
    let ran = run(&tools.ffprobe, &args, cancel, limit).await?;
    if !ran.ok {
        return Err(unreadable());
    }
    read_probe(&ran.stdout)
}

/// What encodes a video: x264 or x265 on the processor, or the encoder of a
/// GPU (NVIDIA's NVENC, Intel's Quick Sync, AMD's AMF).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Encoder {
    Software,
    Nvenc,
    Qsv,
    Amf,
}

impl Encoder {
    /// The GPU encoder's name as the check-in and the screen say it; none for
    /// software.
    pub fn name(&self) -> Option<&'static str> {
        match self {
            Encoder::Software => None,
            Encoder::Nvenc => Some("NVENC"),
            Encoder::Qsv => Some("QSV"),
            Encoder::Amf => Some("AMF"),
        }
    }

    /// The GPU encoder's name as Settings says why it is not used ("Quick
    /// Sync" in full); none for software.
    pub fn full_name(&self) -> Option<&'static str> {
        match self {
            Encoder::Qsv => Some("Quick Sync"),
            other => other.name(),
        }
    }

    /// What the status says made a video: the GPU encoder's name, or
    /// `software`.
    pub fn label(&self) -> &'static str {
        self.name().unwrap_or("software")
    }
}

/// The GPU encoders, in the order they are tried.
const GPU_ENCODERS: [Encoder; 3] = [Encoder::Nvenc, Encoder::Qsv, Encoder::Amf];

/// How long one trial of a GPU encoder may take: it runs once, at the start,
/// and holds no job.
pub const TRIAL_LIMIT: Duration = Duration::from_secs(20);

/// The rate factor of a trial.
const TRIAL_FACTOR: u8 = 30;

/// The arguments that pick the encoder and its quality, and the pixel format
/// it is given: `factor` is the constant rate factor in software, the
/// constant quality value on a GPU (held between 1 and 51 there). HEVC is
/// tagged `hvc1`, as Apple's players want it. `pixel_format` is the
/// source's, which the software encode keeps; each GPU encoder is given its
/// own 4:2:0 format.
fn video_args(encoder: Encoder, codec: Codec, factor: u8, pixel_format: &str) -> Vec<String> {
    let hevc = codec == Codec::Hevc;
    let family = if hevc { "hevc" } else { "h264" };
    let crf = factor.to_string();
    let n = factor.clamp(1, 51).to_string();
    let name = |gpu: &str| format!("{family}_{gpu}");
    let software = if hevc { "libx265" } else { "libx264" };
    let (nvenc, qsv, amf) = (name("nvenc"), name("qsv"), name("amf"));
    let (words, pixels): (Vec<&str>, &str) = match encoder {
        Encoder::Software => (
            vec!["-c:v", software, "-preset", "medium", "-crf", &crf],
            pixel_format,
        ),
        Encoder::Nvenc => (
            vec![
                "-c:v", &nvenc, "-preset", "p5", "-rc", "vbr", "-cq", &n, "-b:v", "0",
            ],
            "yuv420p",
        ),
        Encoder::Qsv => (
            vec!["-c:v", &qsv, "-preset", "medium", "-global_quality", &n],
            "nv12",
        ),
        Encoder::Amf => (
            vec![
                "-c:v", &amf, "-quality", "quality", "-rc", "cqp", "-qp_i", &n, "-qp_p", &n,
            ],
            "nv12",
        ),
    };
    let mut args: Vec<String> = words.into_iter().map(str::to_owned).collect();
    // B-frames, which the driver may turn on, get the same quality. FFmpeg
    // 9.1's `hevc_amf` has no `qp_b` (nor B-frames to set).
    if encoder == Encoder::Amf && !hevc {
        args.extend(["-qp_b".to_owned(), n.clone()]);
    }
    if hevc {
        args.extend(["-tag:v".to_owned(), "hvc1".to_owned()]);
    }
    args.extend(["-pix_fmt".to_owned(), pixels.to_owned()]);
    args
}

/// The arguments of a trial: ten frames of FFmpeg's own test picture
/// encoded in H.264 by `encoder` and thrown away.
fn trial_args(encoder: Encoder) -> Vec<OsString> {
    let mut args: Vec<OsString> = [
        "-hide_banner",
        "-nostdin",
        "-v",
        "error",
        "-f",
        "lavfi",
        "-i",
        "testsrc2=size=256x256:rate=30",
        "-frames:v",
        "10",
    ]
    .map(OsString::from)
    .to_vec();
    args.extend(
        video_args(encoder, Codec::H264, TRIAL_FACTOR, "yuv420p")
            .into_iter()
            .map(OsString::from),
    );
    push(&mut args, &["-f", "null", "-"]);
    args
}

/// What the search for a GPU encoder found: the encoder taken, if any, and
/// why each kind tried before it is not used.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GpuFound {
    pub encoder: Option<Encoder>,
    pub skipped: Vec<Skipped>,
}

/// A kind of GPU encoder whose trial failed, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Skipped {
    pub name: String,
    pub reason: String,
}

/// The most characters of a reason a trial failed.
const REASON_CHARS: usize = 300;

/// Why a trial failed, from its error output under `-v error`: its first
/// line, and after it any line that names a "minimum required" driver, each
/// with FFmpeg's `[name @ address] ` prefixes taken off, joined by a space,
/// cut to 300 characters, and the data folder's path taken out.
fn trial_reason(stderr: &str, data_dir: &Path) -> String {
    let mut lines = stderr
        .lines()
        .map(|line| without_prefixes(line.trim()))
        .filter(|line| !line.is_empty());
    let mut kept: Vec<&str> = lines.next().into_iter().collect();
    kept.extend(lines.filter(|line| line.contains("minimum required")));
    let reason = if kept.is_empty() {
        "the trial failed and said nothing".to_owned()
    } else {
        kept.join(" ")
    };
    let reason: String = reason.chars().take(REASON_CHARS).collect();
    without_data_dir(&reason, data_dir)
}

/// `line` without the `[name @ address] ` prefixes FFmpeg puts at its start
/// (one or more: `[vost#0:0/h264_nvenc @ 0x1] [enc:h264_nvenc @ 0x2] ...`).
fn without_prefixes(mut line: &str) -> &str {
    while let Some(rest) = line.strip_prefix('[')
        && let Some(end) = rest.find("] ")
        && rest[..end].contains(" @ ")
    {
        line = rest[end + 2..].trim_start();
    }
    line
}

/// Tries a ten-frame encode with each GPU encoder in order and answers the
/// first that works, with why each kind tried before it is not used. A trial
/// works when the tool ends with 0 within `limit` (`TRIAL_LIMIT` in the
/// app); kinds after the one taken are not tried. A reason never names the
/// data folder `data_dir`. A cancel ends the search at once, with none
/// found.
pub async fn find_gpu(
    tools: &Tools,
    data_dir: &Path,
    cancel: &CancellationToken,
    limit: Duration,
) -> GpuFound {
    let mut skipped = Vec::new();
    for encoder in GPU_ENCODERS {
        let reason = match run(&tools.ffmpeg, &trial_args(encoder), cancel, Some(limit)).await {
            Ok(ran) if ran.ok => {
                return GpuFound {
                    encoder: Some(encoder),
                    skipped,
                };
            }
            Err(JobError::Cancelled) => {
                return GpuFound {
                    encoder: None,
                    skipped,
                };
            }
            // Without its hardware or its driver, or missing from the build.
            Ok(ran) => trial_reason(&ran.stderr, data_dir),
            Err(JobError::Encoder(line)) if line == TOO_LONG => format!(
                "the trial did not finish in {} seconds",
                TRIAL_LIMIT.as_secs()
            ),
            // FFmpeg could not be started, or was lost.
            Err(JobError::Encoder(line)) => trial_reason(&line, data_dir),
            Err(other) => trial_reason(&other.to_string(), data_dir),
        };
        skipped.push(Skipped {
            name: encoder.full_name().unwrap_or_default().to_owned(),
            reason,
        });
    }
    GpuFound {
        encoder: None,
        skipped,
    }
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

/// Every argument of one encode by `encoder`, the program's name left out.
/// `0:V:0` is the first video stream that is not a cover picture, as the
/// probe reads it (`0:v:0` would take a cover listed first). The pixels are
/// left as stored (`-noautorotate`) and the source's display matrix goes with
/// the stream; every frame keeps its time; the audio is copied; the
/// container's tags are kept, unless the recipe strips them; data streams, subtitles and chapters are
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
    let mut args = Vec::new();
    push(
        &mut args,
        &[
            "-hide_banner",
            "-nostdin",
            "-v",
            "error",
            "-y",
            "-noautorotate",
            "-i",
        ],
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
        ],
    );
    // Stripped, the source's tags are not copied and none of them is written
    // as a key. The display matrix is the stream's side data, not metadata:
    // `-noautorotate` carries it either way, through a `scale` too.
    let (map_metadata, movflags) = match settings.metadata {
        Metadata::Keep => ("0", "+faststart+use_metadata_tags"),
        Metadata::Strip => ("-1", "+faststart"),
    };
    push(&mut args, &["-map_metadata", map_metadata]);
    if target != (facts.width, facts.height) {
        let scale = format!("scale={}:{}:flags=lanczos", target.0, target.1);
        push(&mut args, &["-vf", &scale]);
    }
    let factor = rate_factor(settings.codec, settings.quality);
    args.extend(
        video_args(encoder, settings.codec, factor, &facts.pixel_format)
            .into_iter()
            .map(OsString::from),
    );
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
            movflags,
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

const NOT_WHOLE: &str = "the result is not the whole video";
const NOT_ASKED: &str = "the result is not what the recipe asks";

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
/// `Encoder`, naming the first thing that differs. The probe may take
/// `limit`, or as long as it takes without one.
pub async fn check_result(
    tools: &Tools,
    out: &Path,
    facts: &VideoFacts,
    settings: &VideoSettings,
    target: (u32, u32),
    cancel: &CancellationToken,
    limit: Option<Duration>,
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
    let ran = run(&tools.ffprobe, &args, cancel, limit).await?;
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

/// The microseconds of the result written so far, from a line of
/// `-progress`: `out_time_us=`.
fn out_time(line: &str) -> Option<f64> {
    line.strip_prefix("out_time_us=")?.trim().parse().ok()
}

/// The share of the encode done, from a line of `-progress`, against the
/// source's duration in seconds.
fn progress_of(line: &str, total: f64) -> Option<f32> {
    let share = out_time(line)? / 1e6 / total;
    share.is_finite().then(|| share.clamp(0.0, 1.0) as f32)
}

/// The encoder of a video: the GPU's when one was found and the source is
/// `yuv420p`. A full-range source (`yuvj420p`) is always encoded in
/// software, which keeps its range.
fn encoder_for(facts: &VideoFacts, gpu: Option<Encoder>) -> Encoder {
    match gpu {
        Some(gpu) if facts.pixel_format == "yuv420p" => gpu,
        _ => Encoder::Software,
    }
}

/// One encode by `encoder` to `out`, then `check_result`. It reports 0 as
/// it starts, then the tool's progress above 0.
#[allow(clippy::too_many_arguments)]
async fn encode(
    tools: &Tools,
    facts: &VideoFacts,
    settings: &VideoSettings,
    target: (u32, u32),
    encoder: Encoder,
    source: &Path,
    out: &Path,
    progress: &(dyn Fn(f32) + Sync),
    cancel: &CancellationToken,
    limits: &JobLimits,
) -> Result<(), JobError> {
    progress(0.0);
    let args = encode_args(facts, settings, target, encoder, source, out);
    let total = source_duration(facts);
    // FFmpeg writes a block of progress every half second even while it is
    // stuck (`out_time_us=N/A`, or the same time again): only a time past
    // the last one is the encode moving.
    let furthest = std::sync::Mutex::new(f64::NEG_INFINITY);
    let on_line = |line: &str| {
        if let Some(share) = progress_of(line, total).filter(|share| *share > 0.0) {
            progress(share);
        }
        let Some(micros) = out_time(line) else {
            return false;
        };
        let mut furthest = furthest.lock().unwrap_or_else(|e| e.into_inner());
        let moved = micros > *furthest;
        *furthest = furthest.max(micros);
        moved
    };
    let ran = run_lines(
        &tools.ffmpeg,
        &args,
        cancel,
        limits.video_encode,
        limits.quiet,
        &on_line,
    )
    .await?;
    if !ran.ok {
        return Err(encode_failure(&ran.stderr));
    }
    check_result(
        tools,
        out,
        facts,
        settings,
        target,
        cancel,
        limits.video_probe,
    )
    .await
}

/// How FFmpeg says that the disk is full: `ENOSPC`'s sentence, the same on a
/// Mac (the C library's `strerror`) and on Windows (FFmpeg's own table of
/// `libavutil/error.c`, used by a build without `strerror_r`, as the MinGW
/// builds are), and FFmpeg's fallback for an error it has no words for,
/// with `ENOSPC`'s number, 28 on both systems.
const DISK_FULL: [&str; 2] = ["No space left on device", "Error number -28 occurred"];

/// What a failed encode ends with, from the tool's error output at `-v error`:
/// its first line names the cause (the last is always "Conversion failed!").
/// A line that says the disk is full makes it `NoSpace`, with that line,
/// which is never tried again in software.
fn encode_failure(stderr: &str) -> JobError {
    let lines = || stderr.lines().map(str::trim);
    if let Some(full) = lines().find(|line| DISK_FULL.iter().any(|s| line.contains(s))) {
        return JobError::NoSpace(cut_line(full));
    }
    let line = first_line(stderr);
    JobError::Encoder(if line.is_empty() {
        "ffmpeg failed and said nothing".to_owned()
    } else {
        line
    })
}

/// One video job: the probe, the target, the encode to `work/out.mp4`, and
/// `check_result`. The encode is on `gpu` when the source allows it (see
/// `encoder_for`); a GPU encode whose tool fails, or whose result fails the
/// check, has its file removed and is made once more in software, its
/// progress from 0 again. A GPU encode ended by its limit, or by the quiet
/// limit without its progress moving, is such a failure too, so a driver
/// that hangs is ended and the video is then made in software, under the
/// same limits. A cancel is never tried again, nor a full disk, and a second
/// failure is the software run's. Only `out.mp4` is ever written, and it is
/// left only on success. progress is called with 0.0 to 1.0. The result
/// names the encoder that made it.
///
/// `limits` bounds each probe, each encode and its quiet; what is `None` is
/// not bounded. `gpu_ended` is told how each GPU run ended: `true` when it
/// made the video, `false` when its tool failed, went quiet or ran too long,
/// or its result failed the check (and the video was made again in
/// software). A cancel or a full disk says nothing of the GPU and is not told.
#[allow(clippy::too_many_arguments)]
pub async fn make_video(
    tools: &Tools,
    source: &Path,
    settings: &VideoSettings,
    gpu: Option<Encoder>,
    work: &Path,
    progress: &(dyn Fn(f32) + Sync),
    cancel: &CancellationToken,
    limits: &JobLimits,
    gpu_ended: &(dyn Fn(bool) + Sync),
) -> Result<Made, JobError> {
    let facts = probe(tools, source, cancel, limits.video_probe).await?;
    let target = video_target(&facts, settings);
    let out = work.join("out.mp4");
    let mut leftovers = Leftovers(vec![out.clone()]);

    let encoder = encoder_for(&facts, gpu);
    let run = |encoder| {
        encode(
            tools, &facts, settings, target, encoder, source, &out, progress, cancel, limits,
        )
    };
    let mut made_by = encoder;
    let mut made = run(encoder).await;
    if encoder != Encoder::Software {
        match made {
            Ok(()) => gpu_ended(true),
            Err(JobError::Encoder(_)) => {
                gpu_ended(false);
                // Half a file is never kept, nor sent.
                let _ = std::fs::remove_file(&out);
                made_by = Encoder::Software;
                made = run(Encoder::Software).await;
            }
            Err(_) => {}
        }
    }
    made?;
    let size = std::fs::metadata(&out)
        .map_err(|e| JobError::Encoder(format!("cannot read the result: {e}")))?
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
        encoder: Some(made_by),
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
    fn the_trial_is_ten_frames_of_h264() {
        let words = |encoder| {
            trial_args(encoder)
                .iter()
                .map(|a| a.to_str().unwrap().to_owned())
                .collect::<Vec<_>>()
                .join(" ")
        };
        let start =
            "-hide_banner -nostdin -v error -f lavfi -i testsrc2=size=256x256:rate=30 -frames:v 10";
        assert_eq!(
            words(Encoder::Nvenc),
            format!(
                "{start} -c:v h264_nvenc -preset p5 -rc vbr -cq 30 -b:v 0 -pix_fmt yuv420p -f null -"
            )
        );
        assert_eq!(
            words(Encoder::Qsv),
            format!(
                "{start} -c:v h264_qsv -preset medium -global_quality 30 -pix_fmt nv12 -f null -"
            )
        );
        assert_eq!(
            words(Encoder::Amf),
            format!(
                "{start} -c:v h264_amf -quality quality -rc cqp -qp_i 30 -qp_p 30 -qp_b 30 -pix_fmt nv12 -f null -"
            )
        );
    }

    #[test]
    fn a_failed_encode_is_named_by_its_first_error_line() {
        let detail = |error: JobError| match error {
            JobError::Encoder(d) => ("encoder", d),
            JobError::NoSpace(d) => ("no space", d),
            other => panic!("{other:?}"),
        };
        // What FFmpeg 9.1 prints at `-v error` when x265 refuses the size.
        let refused = "[libx265 @ 0x144e07b80] Image size is too small (2x2).\n\
            [vost#0:0/libx265 @ 0x144e078c0] [enc:libx265 @ 0x6000003a4d20] Error while opening encoder\n\
            Conversion failed!\n";
        assert_eq!(
            detail(encode_failure(refused)),
            (
                "encoder",
                "[libx265 @ 0x144e07b80] Image size is too small (2x2).".to_owned()
            )
        );
        assert_eq!(
            detail(encode_failure("\n  \n")),
            ("encoder", "ffmpeg failed and said nothing".to_owned())
        );
        let long = format!("{}\nConversion failed!", "x".repeat(300));
        assert_eq!(detail(encode_failure(&long)).1, "x".repeat(200));

        // A full disk, as FFmpeg says it on a Mac and on Windows: the same
        // sentence, from the C library's strerror on a Mac and from FFmpeg's
        // own table in a build without strerror_r (the Windows builds);
        // "Error number -28 occurred" is FFmpeg's fallback for ENOSPC.
        let full = [
            "[vost#0:0/libx264 @ 0x10fe04d70] Error submitting a packet to the muxer: No space left on device",
            "[out#0/mp4 @ 000001d2c3e4f5a0] Error writing trailer: No space left on device",
            "[out#0/mp4 @ 000001d2c3e4f5a0] Error muxing a packet: Error number -28 occurred",
        ];
        for line in full {
            let stderr = format!("[libx264 @ 0x1] something first\n{line}\nConversion failed!\n");
            assert_eq!(
                detail(encode_failure(&stderr)),
                ("no space", line.to_owned())
            );
        }
    }

    #[test]
    fn a_full_range_source_is_encoded_in_software() {
        let mut facts = VideoFacts {
            width: 640,
            height: 360,
            rotation: 0,
            codec: Codec::H264,
            pixel_format: "yuv420p".to_owned(),
            range: None,
            primaries: None,
            transfer: None,
            matrix: None,
            has_audio: false,
            duration: 2.0,
            video_duration: None,
        };
        assert_eq!(encoder_for(&facts, Some(Encoder::Qsv)), Encoder::Qsv);
        assert_eq!(encoder_for(&facts, None), Encoder::Software);
        facts.pixel_format = "yuvj420p".to_owned();
        assert_eq!(encoder_for(&facts, Some(Encoder::Qsv)), Encoder::Software);
    }

    #[test]
    fn stripping_changes_two_arguments() {
        let facts = VideoFacts {
            width: 640,
            height: 360,
            rotation: 0,
            codec: Codec::H264,
            pixel_format: "yuv420p".to_owned(),
            range: None,
            primaries: None,
            transfer: None,
            matrix: None,
            has_audio: true,
            duration: 2.0,
            video_duration: None,
        };
        let args = |metadata| {
            let settings = VideoSettings {
                max_width: 1920,
                max_height: 1080,
                codec: Codec::H264,
                quality: 60,
                metadata,
            };
            encode_args(
                &facts,
                &settings,
                (640, 360),
                Encoder::Software,
                Path::new("/data/cache/source"),
                Path::new("/data/work/out.mp4"),
            )
            .into_iter()
            .map(|a| a.into_string().unwrap())
            .collect::<Vec<_>>()
        };
        let kept = args(Metadata::Keep).join(" ");
        assert!(kept.contains(" -map_metadata 0 "), "{kept}");
        assert!(
            kept.contains(" -movflags +faststart+use_metadata_tags "),
            "{kept}"
        );
        let stripped = args(Metadata::Strip).join(" ");
        assert!(stripped.contains(" -noautorotate "), "{stripped}");
        assert_eq!(
            stripped,
            kept.replace(" -map_metadata 0 ", " -map_metadata -1 ")
                .replace(
                    " -movflags +faststart+use_metadata_tags ",
                    " -movflags +faststart "
                )
        );
    }

    #[test]
    fn a_quote_is_plain_and_short() {
        assert_eq!(quoted("matroska,webm"), "matroska,webm");
        assert_eq!(quoted("a b\n<c>/d:e"), "abcde");
        assert_eq!(quoted(&"y".repeat(99)), "y".repeat(40));
        assert_eq!(quoted("é ü"), "unknown");
    }
}
