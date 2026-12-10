//! A video's pictures: its middle frame (`THUMB`, `PREVIEW`) or a strip of
//! frames side by side (`SCRUB`). FFmpeg reads the file where it is, the
//! path on a drive or the signed address on R2, seeking to each frame's
//! time, so only the parts it needs are read; libvips joins the strip and
//! `make_image` encodes it.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Deserialize;
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::api::{ImageSettings, PictureSettings};
use crate::error::JobError;
use crate::image::{
    Encoded, Leftovers, Made, Shrink, encode_within, make_image, read_facts, shrink_factor, smaller,
};
use crate::settings::JobLimits;
use crate::toolbox::missing_filter;
use crate::tools::{Tools, last_line, run, run_in};
use crate::video::{Hdr, input_arg, quoted, tone_map_filter};

pub const NOT_VIDEO: &str = "not a video the app can read";
pub const NO_LENGTH: &str = "the video's length cannot be read";

/// Where the video is: a file read in place, or a signed address FFmpeg
/// reads by ranges. The address holds a secret: nothing the app says
/// quotes it, so a failure never quotes FFmpeg's output.
#[derive(Clone)]
pub enum Input {
    File(PathBuf),
    Address(Url),
}

impl Input {
    fn arg(&self) -> OsString {
        match self {
            Input::File(path) => input_arg(path),
            Input::Address(url) => OsString::from(url.as_str()),
        }
    }

    /// The options of an address, before `-i`: `-rw_timeout <idle µs>`, so
    /// that a storage that goes quiet for `idle` ends the run rather than
    /// hold it, and requests of bounded ranges (`ADDRESS_REQUESTS`).
    fn address_args(&self, idle: Duration) -> Vec<OsString> {
        match self {
            Input::File(_) => Vec::new(),
            Input::Address(_) => {
                let mut args = vec![
                    OsString::from("-rw_timeout"),
                    OsString::from(idle.as_micros().to_string()),
                ];
                args.extend(ADDRESS_REQUESTS.map(OsString::from));
                args
            }
        }
    }
}

/// How FFmpeg asks a storage for a video: each request a range of at most
/// 256 KiB, 16 KiB while it reads the header. Without a bound each request
/// is `bytes=<n>-`, and FFmpeg hangs up when it seeks, after the storage
/// has sent all the connection would take: with the 21 runs of a strip,
/// more than the whole file (tried: 110 % of a 105 MB clip). Bounded, a
/// run costs at most a request more than it reads. A connection lost, or a
/// 5xx, is asked again up to 3 times, waiting at most 4 seconds.
pub const ADDRESS_REQUESTS: [&str; 14] = [
    "-request_size",
    "262144",
    "-initial_request_size",
    "16384",
    "-reconnect",
    "1",
    "-reconnect_on_network_error",
    "1",
    "-reconnect_on_http_error",
    "5xx",
    "-reconnect_max_retries",
    "3",
    "-reconnect_delay_max",
    "4",
];

/// What a storage that refuses the address (a 4xx: an expired signature,
/// an object gone) fails a job with.
pub const STORE_REFUSED: &str = "the store refused the video's address";
/// What a storage that cannot be read (a 5xx, a timeout, a lost or refused
/// connection) fails a job with.
pub const STORE_UNREADABLE: &str = "the video could not be read from its store";

/// FFmpeg's last line, after the address, when what it read is not a video.
const INVALID_DATA: &str = "Invalid data found when processing input";

/// How a failed run of FFmpeg or ffprobe ends the job. Of a file, always
/// `bad`: the file itself is at fault (a drive that dropped is told apart
/// by `make_picture`). At an address the run fails alike for a storage that
/// cannot be reached and for bytes that are no video. A storage that
/// answered an error (FFmpeg's "Server returned") is a `Download` failure,
/// which "make missing" puts back, whatever FFmpeg said after it: a probe
/// whose request for the index at the end is refused also ends with
/// "Invalid data found". A 4xx is `STORE_REFUSED`, another
/// `STORE_UNREADABLE`. Else only FFmpeg's own "Invalid data found when
/// processing input" is `bad`, and anything else `STORE_UNREADABLE`, a
/// refusal in the middle of a frame's read too (FFmpeg then says only
/// "partial file"). The error output is only read to tell them apart: the
/// detail is a fixed sentence and never quotes it, since it holds the
/// address. A 416 is the file's fault, `bad`: its index points past its
/// end (a truncated file), and asking again asks for the same bytes.
fn failed_run(input: &Input, stderr: &str, bad: JobError) -> JobError {
    match input {
        Input::File(_) => bad,
        Input::Address(_) if past_the_end(stderr) => bad,
        Input::Address(_) => store_failure(stderr).unwrap_or_else(|| {
            if last_line(stderr).ends_with(INVALID_DATA) {
                bad
            } else {
                JobError::Download(STORE_UNREADABLE.to_owned())
            }
        }),
    }
}

/// Whether the storage refused a range past the file's end (FFmpeg's
/// "Server returned 416"): the file's fault, not the storage's.
fn past_the_end(stderr: &str) -> bool {
    stderr.contains("Server returned 416")
}

/// The `Download` failure of a storage that answered an error, from
/// FFmpeg's "Server returned" line.
fn store_failure(stderr: &str) -> Option<JobError> {
    if stderr.contains("Server returned 4") {
        Some(JobError::Download(STORE_REFUSED.to_owned()))
    } else if stderr.contains("Server returned") {
        Some(JobError::Download(STORE_UNREADABLE.to_owned()))
    } else {
        None
    }
}

/// What a frame's runs that ended well but wrote no file end the job with:
/// `no frame at <t> s`, unless the input is an address and the run said an
/// error (at `-v error`, any line): FFmpeg turns a demuxer's I/O error into
/// the end of the file and exits 0, so a connection lost late takes the
/// shape of a seek past the end, which says nothing. That is a `Download`
/// failure, as `failed_run` words it, but for a 416, the file's. `runs` are
/// the runs' error output in order, and only the last, the
/// `-noaccurate_seek` run's, is read: the accurate run decodes from the key
/// frame before `t`, and a decoder's complaint there (an HEVC open GOP's
/// missing references) is the file's.
fn no_frame(input: &Input, runs: &[String], t: f64) -> JobError {
    let stderr = runs.last().map_or("", String::as_str);
    match input {
        Input::Address(_) if !stderr.trim().is_empty() && !past_the_end(stderr) => {
            store_failure(stderr).unwrap_or_else(|| JobError::Download(STORE_UNREADABLE.to_owned()))
        }
        _ => JobError::Unsupported(format!("no frame at {t:.2} s")),
    }
}

/// What the frames need of a video: its length in seconds, more than 0,
/// its transfer and range when it is HDR, and whether it is an MP4 or MOV.
#[derive(Debug, Clone, PartialEq)]
pub struct FrameFacts {
    pub duration: f64,
    pub hdr: Option<Hdr>,
    pub range: Option<String>,
    /// An MP4 or MOV (ffprobe's `format_name` names `mp4` or `mov`): its
    /// header lists every stream with what decoding it needs, so a frame is
    /// taken with `-nofind_stream_info`, and no run reads the first packets
    /// of the file to learn what the header already says (at an address, a
    /// request each run). Another container (an MPEG-TS lists its streams
    /// only in its packets) is read as FFmpeg reads any.
    pub mp4_or_mov: bool,
}

/// The part of ffprobe's answer the frames read.
#[derive(Deserialize)]
struct Answer {
    #[serde(default)]
    streams: Vec<Stream>,
    format: Option<Format>,
}

#[derive(Deserialize)]
struct Format {
    format_name: Option<String>,
    duration: Option<String>,
}

#[derive(Deserialize)]
struct Stream {
    codec_type: Option<String>,
    duration: Option<String>,
    color_range: Option<String>,
    color_transfer: Option<String>,
    disposition: Option<Disposition>,
}

#[derive(Deserialize)]
struct Disposition {
    attached_pic: Option<i64>,
}

/// What the probe asks ffprobe for: only what `read_frame_probe` reads.
const ENTRIES: &str = "format=format_name,duration\
    :stream=codec_type,duration,color_range,color_transfer\
    :stream_disposition=attached_pic";

/// A duration as ffprobe writes it: none unless a finite number above 0.
fn seconds(value: Option<&str>) -> Option<f64> {
    value
        .and_then(|d| d.trim().parse::<f64>().ok())
        .filter(|d| d.is_finite() && *d > 0.0)
}

fn not_video() -> JobError {
    JobError::Unsupported(NOT_VIDEO.to_owned())
}

/// Reads ffprobe's answer leniently: any video FFmpeg decodes makes a
/// picture, whatever its container, codec or pixel format. The video is
/// the first video stream that is not a cover (`attached_pic`); its length
/// is its own duration, else the container's. No such stream, or an answer
/// that cannot be read, is `NOT_VIDEO`; no length `NO_LENGTH`.
pub fn read_frame_probe(json: &str) -> Result<FrameFacts, JobError> {
    let answer: Answer = serde_json::from_str(json).map_err(|_| not_video())?;
    let video = answer
        .streams
        .iter()
        .find(|s| {
            s.codec_type.as_deref() == Some("video")
                && s.disposition.as_ref().and_then(|d| d.attached_pic) != Some(1)
        })
        .ok_or_else(not_video)?;
    let duration = seconds(video.duration.as_deref())
        .or_else(|| seconds(answer.format.as_ref()?.duration.as_deref()))
        .ok_or_else(|| JobError::Unsupported(NO_LENGTH.to_owned()))?;
    let hdr = match video.color_transfer.as_deref() {
        Some("smpte2084") => Some(Hdr::Pq),
        Some("arib-std-b67") => Some(Hdr::Hlg),
        _ => None,
    };
    let range = video
        .color_range
        .as_deref()
        .filter(|r| !r.is_empty() && *r != "unknown")
        .map(quoted);
    let mp4_or_mov = answer
        .format
        .as_ref()
        .and_then(|f| f.format_name.as_deref())
        .is_some_and(|name| name.split(',').any(|f| f == "mp4" || f == "mov"));
    Ok(FrameFacts {
        duration,
        hdr,
        range,
        mp4_or_mov,
    })
}

/// The time of each frame, in seconds: frame `i` of `frames` at the middle
/// of its share of the length, `(i + 0.5) / frames` of it. One frame is the
/// middle.
pub fn frame_times(duration: f64, frames: u32) -> Vec<f64> {
    (0..frames)
        .map(|i| (f64::from(i) + 0.5) / f64::from(frames) * duration)
        .collect()
}

/// The filter of one frame: fitted inside `fit` (never enlarged, even
/// sides), then the tone map of an HDR video, as the video recipes use it.
/// FFmpeg's `autorotate` turns the frame before it.
pub fn frame_filter(facts: &FrameFacts, (width, height): (u32, u32)) -> String {
    let scale = format!(
        "scale=w='min(iw,{width})':h='min(ih,{height})':force_original_aspect_ratio=decrease:force_divisible_by=2"
    );
    match facts.hdr {
        Some(hdr) => format!("{scale},{}", tone_map_filter(hdr, facts.range.as_deref())),
        None => scale,
    }
}

/// One run of ffprobe, under `limits.video_probe`. A run that fails is
/// `NOT_VIDEO`, whatever FFmpeg said (it may quote the address).
async fn probe(
    tools: &Tools,
    input: &Input,
    cancel: &CancellationToken,
    limits: &JobLimits,
    idle: Duration,
) -> Result<FrameFacts, JobError> {
    let mut args: Vec<OsString> = ["-v", "error"].map(OsString::from).to_vec();
    args.extend(input.address_args(idle));
    args.extend(["-print_format", "json", "-show_entries", ENTRIES].map(OsString::from));
    args.push(input.arg());
    let ran = run(&tools.ffprobe, &args, cancel, limits.video_probe).await?;
    if !ran.ok {
        return Err(failed_run(input, &ran.stderr, not_video()));
    }
    read_frame_probe(&ran.stdout)
}

/// The frame at `t` seconds into `out`, a PNG, under `limits.video_encode`.
/// When the run ends well but writes nothing (`t` is after the last frame:
/// a clip shorter than 20 frames' worth, a one-frame video, a last frame
/// held long, a Matroska whose audio outlasts its picture), it is run once
/// more with `-noaccurate_seek`, which writes the key frame at or before
/// `t`. A run that fails is `failed_run`'s; one that still writes no file is
/// `no_frame`'s; never FFmpeg's own words.
#[allow(clippy::too_many_arguments)]
async fn take_frame(
    tools: &Tools,
    input: &Input,
    facts: &FrameFacts,
    t: f64,
    filter: &str,
    out: &Path,
    cancel: &CancellationToken,
    limits: &JobLimits,
    idle: Duration,
) -> Result<(), JobError> {
    let mut said = Vec::new();
    for accurate in [true, false] {
        let args = frame_args(input, facts, t, accurate, filter, out, idle);
        // `-y` writes over it, but a run that writes nothing must not find one.
        let _ = std::fs::remove_file(out);
        let ran = run(&tools.ffmpeg, &args, cancel, limits.video_encode).await?;
        if !ran.ok {
            let none = JobError::Unsupported(format!("no frame at {t:.2} s"));
            return Err(failed_run(input, &ran.stderr, none));
        }
        if std::fs::metadata(out).is_ok_and(|m| m.is_file() && m.len() > 0) {
            return Ok(());
        }
        said.push(ran.stderr);
    }
    Err(no_frame(input, &said, t))
}

/// The arguments of one frame's run; `accurate` false adds `-noaccurate_seek`.
fn frame_args(
    input: &Input,
    facts: &FrameFacts,
    t: f64,
    accurate: bool,
    filter: &str,
    out: &Path,
    idle: Duration,
) -> Vec<OsString> {
    let mut args: Vec<OsString> = ["-hide_banner", "-nostdin", "-v", "error"]
        .map(OsString::from)
        .to_vec();
    args.extend(input.address_args(idle));
    if facts.mp4_or_mov {
        args.push(OsString::from("-nofind_stream_info"));
    }
    if !accurate {
        args.push(OsString::from("-noaccurate_seek"));
    }
    args.extend([OsString::from("-ss"), OsString::from(format!("{t:.3}"))]);
    args.push(OsString::from("-i"));
    args.push(input.arg());
    args.extend(["-map", "0:V:0", "-frames:v", "1", "-vf"].map(OsString::from));
    args.push(OsString::from(filter));
    args.extend(["-c:v", "png", "-f", "image2", "-update", "1", "-y"].map(OsString::from));
    // With `-update 1` the name is a name, never a pattern of `%d`.
    args.push(input_arg(out));
    args
}

/// A video's picture: one frame at the middle (`frame_count() == 1`), made
/// by `make_image` with `settings.image`; or a strip of `n` frames, each at
/// the middle of its `n`th of the length, joined left to right by libvips and
/// encoded with `n` times the width. A strip over its bytes at the lowest
/// quality has its frames shrunk, a whole pixel at a time, and is joined and
/// encoded again, so its width stays `n` equal frames: it is never shrunk
/// whole.
///
/// `idle` bounds a quiet storage when the video is at an address. The
/// frames take the progress from 0 to 0.8, the encode the rest. Every
/// work file but the result goes however it ends.
#[allow(clippy::too_many_arguments)]
pub async fn make_video_picture(
    tools: &Tools,
    input: &Input,
    settings: &PictureSettings,
    work: &Path,
    progress: &(dyn Fn(f32) + Sync),
    cancel: &CancellationToken,
    limits: &JobLimits,
    idle: Duration,
) -> Result<Made, JobError> {
    let facts = probe(tools, input, cancel, limits, idle).await?;
    // The tool, not the file, lacks something: an FFmpeg of one's own may
    // have no `zscale`.
    if facts.hdr.is_some()
        && let Some(filter) = missing_filter(tools, cancel).await
    {
        if cancel.is_cancelled() {
            return Err(JobError::Cancelled);
        }
        return Err(JobError::Encoder(format!(
            "FFmpeg has no {filter} filter, which HDR video needs"
        )));
    }

    let image = &settings.image;
    let n = settings.frame_count();
    let filter = frame_filter(&facts, (image.max_width, image.max_height));
    let mut leftovers = Leftovers(Vec::new());
    let mut frames = Vec::new();
    for (i, t) in frame_times(facts.duration, n).into_iter().enumerate() {
        let name = format!("frame-{i:02}.png");
        let out = work.join(&name);
        leftovers.0.push(out.clone());
        take_frame(tools, input, &facts, t, &filter, &out, cancel, limits, idle).await?;
        frames.push(name);
        progress(0.8 * (i + 1) as f32 / n as f32);
    }

    // The frames are the app's own, inside the recipe's sides: the device's
    // pixel limit, which is for originals, does not apply to them.
    let limits = JobLimits {
        max_pixels: None,
        ..*limits
    };
    // Each encode of the strip's shrink starts its own count again: what is
    // reported only ever rises.
    let reported = std::sync::Mutex::new(0.8f32);
    let encoding = |p: f32| {
        let now = 0.8 + 0.2 * p;
        let mut high = reported.lock().unwrap_or_else(|e| e.into_inner());
        if now > *high {
            *high = now;
            progress(now);
        }
    };

    if n == 1 {
        let frame = work.join(&frames[0]);
        return make_image(tools, &frame, image, work, &encoding, cancel, &limits).await;
    }

    let strip_settings = ImageSettings {
        max_width: image.max_width.saturating_mul(n),
        ..image.clone()
    };
    let strip = work.join("strip.png");
    leftovers.0.push(strip.clone());
    // The frame is the app's own PNG: one it cannot read is its own fault.
    let first = read_facts(tools, &work.join(&frames[0]), cancel, limits.image_tool)
        .await
        .map_err(|e| match e {
            JobError::Unsupported(detail) => {
                JobError::Encoder(format!("cannot read a frame: {detail}"))
            }
            other => other,
        })?;
    let taken = (first.width, first.height);
    let mut sides = taken;
    let mut joined = frames.clone();
    let small: Vec<String> = (0..n).map(|i| format!("small-{i:02}.png")).collect();
    leftovers.0.extend(small.iter().map(|name| work.join(name)));
    loop {
        join(tools, &joined, work, cancel, &limits).await?;
        let made = encode_within(
            tools,
            &strip,
            &strip_settings,
            work,
            &encoding,
            cancel,
            &limits,
            Shrink::Never,
        )
        .await?;
        let size = match made {
            Encoded::Made(made) => return Ok(made),
            Encoded::OverAtFloor(size) => size,
        };
        if sides == (1, 1) {
            return Err(JobError::Encoder(format!(
                "cannot fit {} bytes, even at 1 pixel a side",
                image.max_bytes
            )));
        }
        sides = smaller(taken, sides, shrink_factor(image.max_bytes, size));
        for (frame, out) in frames.iter().zip(&small) {
            shrink(tools, frame, out, sides, work, cancel, &limits).await?;
        }
        joined.clone_from(&small);
    }
}

/// `vips arrayjoin "<frames>" strip.png --across <n>`, run in `work`: the
/// list is split at spaces, so it names the frames from there.
async fn join(
    tools: &Tools,
    frames: &[String],
    work: &Path,
    cancel: &CancellationToken,
    limits: &JobLimits,
) -> Result<(), JobError> {
    let args = [
        OsString::from("arrayjoin"),
        OsString::from(frames.join(" ")),
        OsString::from("strip.png"),
        OsString::from("--across"),
        OsString::from(frames.len().to_string()),
    ];
    let ran = run_in(&tools.vips, &args, work, cancel, limits.image_tool).await?;
    vips_ran(ran.ok, &ran.stderr)
}

/// `vips thumbnail <frame> <out> <w> --height <h> --size force`, run in `work`.
async fn shrink(
    tools: &Tools,
    frame: &str,
    out: &str,
    (width, height): (u32, u32),
    work: &Path,
    cancel: &CancellationToken,
    limits: &JobLimits,
) -> Result<(), JobError> {
    let args = [
        "thumbnail",
        frame,
        out,
        &width.to_string(),
        "--height",
        &height.to_string(),
        "--size",
        "force",
    ]
    .map(OsString::from);
    let ran = run_in(&tools.vips, &args, work, cancel, limits.image_tool).await?;
    vips_ran(ran.ok, &ran.stderr)
}

fn vips_ran(ok: bool, stderr: &str) -> Result<(), JobError> {
    if ok {
        return Ok(());
    }
    let line = last_line(stderr);
    Err(JobError::Encoder(if line.is_empty() {
        "vips failed and said nothing".to_owned()
    } else {
        line
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn address() -> Input {
        Input::Address(Url::parse("https://bucket.example/o?sig=SECRET").unwrap())
    }

    fn bad() -> JobError {
        JobError::Unsupported(NOT_VIDEO.to_owned())
    }

    /// `JobError` has no `PartialEq`: its kind and detail as printed.
    fn said(error: JobError) -> String {
        format!("{error:?}")
    }

    #[test]
    fn a_refusal_before_invalid_data_is_a_download_failure() {
        // A probe whose request for the index at the end is refused ends
        // with FFmpeg's "Invalid data" line: the refusal decides.
        let stderr = "[https @ 0x1] HTTP error 403 Forbidden\n\
            [mov,mp4 @ 0x2] Server returned 403 Forbidden (access denied)\n\
            [mov,mp4 @ 0x2] moov atom not found\n\
            https://bucket.example/o?sig=SECRET: Invalid data found when processing input";
        assert_eq!(
            said(failed_run(&address(), stderr, bad())),
            said(JobError::Download(STORE_REFUSED.to_owned()))
        );
        let stderr = "Server returned 5XX Server Error reply\n\
            https://bucket.example/o?sig=SECRET: Invalid data found when processing input";
        assert_eq!(
            said(failed_run(&address(), stderr, bad())),
            said(JobError::Download(STORE_UNREADABLE.to_owned()))
        );
        // Bytes that are no video stay unsupported.
        let stderr =
            "https://bucket.example/o?sig=SECRET: Invalid data found when processing input";
        assert_eq!(said(failed_run(&address(), stderr, bad())), said(bad()));
        assert_eq!(
            said(failed_run(&address(), "Connection refused", bad())),
            said(JobError::Download(STORE_UNREADABLE.to_owned()))
        );
        assert_eq!(
            said(failed_run(
                &Input::File("v.mp4".into()),
                "Server returned 403",
                bad()
            )),
            said(bad())
        );
    }

    #[test]
    fn a_range_past_the_end_is_the_files_fault() {
        // An index that points past the end of a truncated file asks for
        // bytes that are not there: the storage answers 416, every time.
        let stderr = "[https @ 0x1] HTTP error 416 Requested Range Not Satisfiable\n\
            [mov,mp4 @ 0x2] Server returned 416 Requested Range Not Satisfiable\n\
            https://bucket.example/o?sig=SECRET: Invalid data found when processing input";
        assert_eq!(said(failed_run(&address(), stderr, bad())), said(bad()));
        let stderr = "Server returned 416 Requested Range Not Satisfiable\n\
            Error while seeking";
        assert_eq!(said(failed_run(&address(), stderr, bad())), said(bad()));
        assert_eq!(
            said(no_frame(
                &address(),
                &[String::new(), stderr.to_owned()],
                1.0
            )),
            said(JobError::Unsupported("no frame at 1.00 s".to_owned()))
        );
    }

    #[test]
    fn no_frame_at_an_address_that_said_an_error_is_a_download_failure() {
        let none = || JobError::Unsupported("no frame at 1.00 s".to_owned());
        let quick = |stderr: &str| [String::new(), stderr.to_owned()];
        // FFmpeg turns an I/O error into the end of the file and exits 0.
        assert_eq!(
            said(no_frame(
                &address(),
                &quick("[https @ 0x1] Connection reset by peer\n"),
                1.0
            )),
            said(JobError::Download(STORE_UNREADABLE.to_owned()))
        );
        assert_eq!(
            said(no_frame(
                &address(),
                &quick("Server returned 403 Forbidden (access denied)"),
                1.0
            )),
            said(JobError::Download(STORE_REFUSED.to_owned()))
        );
        // A seek past the end says nothing at `-v error`.
        assert_eq!(said(no_frame(&address(), &quick(""), 1.0)), said(none()));
        assert_eq!(said(no_frame(&address(), &quick(" \n"), 1.0)), said(none()));
        assert_eq!(
            said(no_frame(
                &Input::File("v.mp4".into()),
                &quick("an error"),
                1.0
            )),
            said(none())
        );
    }

    #[test]
    fn no_frame_reads_only_the_quick_runs_errors() {
        // The accurate run decodes from the key frame before `t`: a
        // decoder's complaint there (an HEVC open GOP's missing references)
        // is the file's, and says nothing of the storage.
        let accurate = "[hevc @ 0x1] Could not find ref with POC 12\n".to_owned();
        assert_eq!(
            said(no_frame(
                &address(),
                &[accurate.clone(), String::new()],
                1.0
            )),
            said(JobError::Unsupported("no frame at 1.00 s".to_owned()))
        );
        assert_eq!(
            said(no_frame(
                &address(),
                &[accurate, "Connection reset by peer".to_owned()],
                1.0
            )),
            said(JobError::Download(STORE_UNREADABLE.to_owned()))
        );
    }
}
