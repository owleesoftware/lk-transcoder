#[path = "support/clips.rs"]
mod clips;
#[path = "support/ranges.rs"]
mod ranges;
mod support;

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use clips::Clips;
use engine::api::PictureSettings;
use engine::error::JobError;
use engine::frames::{
    ADDRESS_REQUESTS, FrameFacts, Input, NO_LENGTH, NOT_VIDEO, STORE_REFUSED, STORE_UNREADABLE,
    frame_filter, frame_times, make_video_picture, read_frame_probe,
};
use engine::image::Made;
use engine::settings::JobLimits;
use engine::toolbox::{lists_input_protocol, reads_https, takes_bounded_requests};
use engine::video::{Hdr, tone_map_filter};
use ranges::{Counted, Ranges, asked};
use serde_json::json;
use tokio_util::sync::CancellationToken;
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

/// Thirty seconds without a byte: a loaded machine never trips it.
const IDLE: Duration = Duration::from_secs(30);

fn thumb() -> PictureSettings {
    serde_json::from_value(json!({"maxWidth":512,"maxHeight":512,"maxBytes":80000,"format":"WEBP","metadata":"STRIP","sources":["IMAGE","RAW","VIDEO"],"frame":"MIDDLE"})).unwrap()
}

fn scrub() -> PictureSettings {
    serde_json::from_value(json!({"maxWidth":512,"maxHeight":512,"maxBytes":800000,"format":"WEBP","metadata":"STRIP","sources":["VIDEO"],"frames":20})).unwrap()
}

fn files_in(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .expect("the work directory")
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

fn tempdir() -> tempfile::TempDir {
    tempfile::tempdir().unwrap()
}

async fn make(input: Input, settings: &PictureSettings, work: &Path) -> Result<Made, JobError> {
    make_video_picture(
        &clips::tools(),
        &input,
        settings,
        work,
        &|_| {},
        &CancellationToken::new(),
        &JobLimits::NONE,
        IDLE,
    )
    .await
}

fn file(path: PathBuf) -> Input {
    Input::File(path)
}

fn centre_grey(made: &Made) -> f64 {
    support::pixel(&made.path, made.width / 2, made.height / 2)[0]
}

#[test]
fn the_strip_takes_each_frame_from_the_middle_of_its_twentieth() {
    let t = frame_times(10.0, 20);
    assert_eq!(t.len(), 20);
    assert!((t[0] - 0.25).abs() < 1e-9 && (t[19] - 9.75).abs() < 1e-9);
    assert_eq!(frame_times(10.0, 1), [5.0]);
}

#[test]
fn the_probe_takes_the_first_video_that_is_not_a_cover() {
    let probe = |streams: serde_json::Value, format: serde_json::Value| {
        read_frame_probe(&json!({"streams": streams, "format": format}).to_string())
    };
    let cover = json!({"codec_type":"video","disposition":{"attached_pic":1}});
    let audio = json!({"codec_type":"audio","duration":"9.0"});
    // The stream's own duration first, else the format's.
    assert_eq!(
        probe(
            json!([cover, audio, {"codec_type":"video","duration":"7.5","disposition":{"attached_pic":0}}]),
            json!({"format_name":"mov,mp4,m4a,3gp,3g2,mj2","duration":"9.0"})
        )
        .unwrap(),
        FrameFacts {
            duration: 7.5,
            hdr: None,
            range: None,
            mp4_or_mov: true
        }
    );
    assert!(
        !probe(
            json!([{"codec_type":"video"}]),
            json!({"format_name":"mpegts","duration":"9.0"})
        )
        .unwrap()
        .mp4_or_mov
    );
    assert_eq!(
        probe(json!([{"codec_type":"video"}]), json!({"duration":"9.0"}))
            .unwrap()
            .duration,
        9.0
    );
    // HDR is read as the video job reads it.
    let hdr = |transfer: &str, range: &str| {
        probe(
            json!([{"codec_type":"video","duration":"2","color_transfer":transfer,"color_range":range}]),
            json!({}),
        )
        .unwrap()
    };
    assert_eq!(
        hdr("smpte2084", "pc"),
        FrameFacts {
            duration: 2.0,
            hdr: Some(Hdr::Pq),
            range: Some("pc".to_owned()),
            mp4_or_mov: false
        }
    );
    assert_eq!(hdr("arib-std-b67", "tv").hdr, Some(Hdr::Hlg));
    assert_eq!(
        hdr("bt709", "unknown"),
        FrameFacts {
            duration: 2.0,
            hdr: None,
            range: None,
            mp4_or_mov: false
        }
    );
    // No length.
    for (stream, format) in [
        (json!({"codec_type":"video"}), json!({})),
        (
            json!({"codec_type":"video","duration":"0.000000"}),
            json!({"duration":"0"}),
        ),
        (
            json!({"codec_type":"video","duration":"N/A"}),
            json!({"duration":"inf"}),
        ),
        (json!({"codec_type":"video"}), json!({"duration":"-3"})),
    ] {
        assert!(
            matches!(probe(json!([stream]), format.clone()), Err(JobError::Unsupported(d)) if d == NO_LENGTH),
            "{format}"
        );
    }
    // Not a video.
    for answer in [
        "",
        "not json",
        "{}",
        r#"{"streams":[]}"#,
        &json!({"streams":[cover, audio],"format":{"duration":"9"}}).to_string(),
        r#"{"streams":[{"codec_type":7}]}"#,
    ] {
        assert!(
            matches!(read_frame_probe(answer), Err(JobError::Unsupported(d)) if d == NOT_VIDEO),
            "{answer}"
        );
    }
}

#[test]
fn the_frame_is_fitted_then_tone_mapped() {
    let plain = FrameFacts {
        duration: 2.0,
        hdr: None,
        range: None,
        mp4_or_mov: true,
    };
    let fitted = "scale=w='min(iw,512)':h='min(ih,288)':force_original_aspect_ratio=decrease:force_divisible_by=2";
    assert_eq!(frame_filter(&plain, (512, 288)), fitted);
    let hlg = FrameFacts {
        hdr: Some(Hdr::Hlg),
        range: Some("pc".to_owned()),
        ..plain
    };
    assert_eq!(
        frame_filter(&hlg, (512, 288)),
        format!("{fitted},{}", tone_map_filter(Hdr::Hlg, Some("pc")))
    );
}

#[tokio::test]
async fn a_ten_second_clip_makes_one_strip_twenty_frames_wide() {
    let _encodes = support::heavy().await;
    let clips = Clips::plain();
    let clip = clips.ramp_clip(10);
    let work = tempdir();
    let seen = Mutex::new(Vec::new());
    let made = make_video_picture(
        &clips::tools(),
        &Input::File(clip),
        &scrub(),
        work.path(),
        &|p| seen.lock().unwrap().push(p),
        &CancellationToken::new(),
        &JobLimits::NONE,
        IDLE,
    )
    .await
    .unwrap();
    assert_eq!(
        (made.width, made.height, made.content_type),
        (10_240, 288, "image/webp")
    );
    assert!(made.size <= 800_000, "{} bytes", made.size);
    for i in 0..20u32 {
        let grey = support::pixel(&made.path, i * 512 + 256, 144)[0];
        let want = 25.0 * (f64::from(i) + 0.5) / 2.0; // frame 0 from 0.25 s: 6.25
        assert!((grey - want).abs() <= 5.0, "frame {i}: {grey} not {want}");
    }
    assert_eq!(
        files_in(work.path()),
        [made.path.file_name().unwrap().to_string_lossy()]
    );
    // The frames take the progress to 0.8, the encode the rest.
    let seen = seen.into_inner().unwrap();
    assert!(seen.iter().all(|p| (0.0..=1.0).contains(p)), "{seen:?}");
    assert_eq!(seen.iter().filter(|p| **p <= 0.8).count(), 20, "{seen:?}");
    assert_eq!(seen.last(), Some(&1.0));
}

#[tokio::test]
async fn a_strip_over_its_byte_limit_keeps_twenty_equal_frames() {
    let _encodes = support::heavy().await;
    let clips = Clips::plain();
    let clip = clips.base();
    let work = tempdir();
    let mut tight = scrub();
    tight.image.max_bytes = 20_000;
    let seen = Mutex::new(Vec::new());
    let made = make_video_picture(
        &clips::tools(),
        &Input::File(clip),
        &tight,
        work.path(),
        &|p| seen.lock().unwrap().push(p),
        &CancellationToken::new(),
        &JobLimits::NONE,
        IDLE,
    )
    .await
    .unwrap();
    // Each encode of the shrink starts its own count: the progress still
    // only rises.
    let seen = seen.into_inner().unwrap();
    assert!(seen.windows(2).all(|w| w[0] <= w[1]), "{seen:?}");
    assert_eq!(seen.last(), Some(&1.0));
    assert!(made.size <= 20_000, "{} bytes", made.size);
    assert!(made.width < 10_240, "{} by {}", made.width, made.height);
    assert_eq!(made.width % 20, 0, "{} by {}", made.width, made.height);
    // Each frame keeps the video's proportions, to a pixel.
    let frame = made.width / 20;
    let want = f64::from(frame) * 360.0 / 640.0;
    assert!(
        (f64::from(made.height) - want).abs() <= 2.0,
        "{} by {}",
        made.width,
        made.height
    );
    assert_eq!(
        files_in(work.path()),
        [made.path.file_name().unwrap().to_string_lossy()]
    );
}

#[tokio::test]
async fn thumb_is_the_middle_frame_turned() {
    let _encodes = support::heavy().await;
    let clips = Clips::plain();

    let work = tempdir();
    let made = make(file(clips.ramp_clip(10)), &thumb(), work.path())
        .await
        .unwrap();
    assert_eq!(
        (made.width, made.height, made.content_type),
        (512, 288, "image/webp")
    );
    assert!(made.size <= 80_000);
    let grey = centre_grey(&made);
    assert!((grey - 125.0).abs() <= 5.0, "{grey}");
    assert_eq!(
        files_in(work.path()),
        [made.path.file_name().unwrap().to_string_lossy()]
    );

    let made = make(file(clips.rotated(90)), &thumb(), tempdir().path())
        .await
        .unwrap();
    assert_eq!((made.width, made.height), (288, 512));

    for clip in [clips.mkv(), clips.cover_first()] {
        let made = make(file(clip.clone()), &thumb(), tempdir().path())
            .await
            .unwrap();
        assert_eq!((made.width, made.height), (512, 288), "{clip:?}");
    }
}

/// Needs FFmpeg with `zscale` (`Clips::new`): not Homebrew's own.
#[tokio::test]
async fn thumb_is_the_middle_frame_turned_and_tone_mapped() {
    let _encodes = support::heavy().await;
    let clips = Clips::new();
    for hdr in [Hdr::Pq, Hdr::Hlg] {
        let work = tempdir();
        let made = make(file(clips.reference_white(hdr)), &thumb(), work.path())
            .await
            .unwrap();
        assert_eq!((made.width, made.height), (512, 288), "{hdr:?}");
        // Not tone-mapped it would be about 148 (PQ) and 191 (HLG).
        let grey = centre_grey(&made);
        assert!((200.0..=235.0).contains(&grey), "{hdr:?}: {grey}");
    }
}

#[tokio::test]
async fn a_video_is_read_from_its_address() {
    let _encodes = support::heavy().await;
    let clips = Clips::plain();
    let bytes = std::fs::read(clips.base()).unwrap();
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(Ranges::new(bytes))
        .mount(&server)
        .await;
    let url = url::Url::parse(&format!("{}/bucket/original?sig=SECRET_SIG", server.uri())).unwrap();
    let made = make(Input::Address(url), &thumb(), tempdir().path())
        .await
        .unwrap();
    assert_eq!((made.width, made.height), (512, 288));
    let requests = server.received_requests().await.unwrap();
    let ranges = asked(&requests);
    assert!(!ranges.is_empty());
    assert!(ranges.iter().all(|r| r.starts_with("bytes=")), "{ranges:?}");

    // What is not a video fails, and no detail holds the address.
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(Ranges::new(b"not a video at all".to_vec()))
        .mount(&server)
        .await;
    let url = url::Url::parse(&format!("{}/bucket/original?sig=SECRET_SIG", server.uri())).unwrap();
    let work = tempdir();
    let result = make(Input::Address(url), &thumb(), work.path()).await;
    assert!(
        matches!(&result, Err(JobError::Unsupported(d)) if d == NOT_VIDEO),
        "{result:?}"
    );
    assert!(files_in(work.path()).is_empty());
}

/// Review Focus 4: a large video on R2 is read by a few ranges, never
/// whole. Each frame's run reads the header, the index and the key frame
/// before its time on, in requests of at most 256 KiB; the stand-in counts
/// what it sent, the rest of a request FFmpeg hung up on included. The clip
/// is 20 minutes, 240 MB, a key frame each second (SCRUB reads about 3.5 %
/// of it, THUMB 0.3 %); a run's own cost is in requests, so a 4 GB file
/// reads a smaller share.
#[tokio::test]
async fn the_frames_of_a_large_video_on_r2_are_read_by_range() {
    let _encodes = support::heavy().await;
    let clips = Clips::plain();
    let clip = clips.long(1200);
    let bytes = std::fs::read(&clip).unwrap();
    let len = bytes.len() as u64;
    let bucket = Counted::serve(bytes).await;
    for (name, settings, width) in [("SCRUB", scrub(), 3200), ("THUMB", thumb(), 160)] {
        bucket.reset();
        let started = Instant::now();
        let made = make(
            Input::Address(bucket.url.clone()),
            &settings,
            tempdir().path(),
        )
        .await
        .unwrap();
        assert_eq!((made.width, made.height), (width, 90), "{name}");
        let (fetched, ranges) = (bucket.sent(), bucket.asked());
        println!(
            "{name}: {fetched} of {len} bytes ({:.2} %), {} requests, {:?}",
            fetched as f64 * 100.0 / len as f64,
            ranges.len(),
            started.elapsed()
        );
        assert!(ranges.iter().all(|r| r.starts_with("bytes=")), "{ranges:?}");
        assert!(
            fetched * 20 < len,
            "{name} fetched {fetched} of {len} bytes"
        );
    }
}

#[tokio::test]
async fn a_zero_length_or_unreadable_video_fails_without_hanging() {
    let _alone = support::alone().await;
    let clips = Clips::plain();
    for bytes in [&b""[..], b"not a video at all"] {
        let file = clips.file("unreadable.mp4", bytes);
        let work = tempdir();
        let started = Instant::now();
        let result = make(Input::File(file), &thumb(), work.path()).await;
        assert!(
            matches!(&result, Err(JobError::Unsupported(d)) if d == NOT_VIDEO),
            "{result:?}"
        );
        assert!(started.elapsed() < Duration::from_secs(2));
        assert!(files_in(work.path()).is_empty());
    }
    let work = tempdir();
    let result = make(Input::File(clips.live_matroska()), &thumb(), work.path()).await;
    assert!(
        matches!(&result, Err(JobError::Unsupported(d)) if d == NO_LENGTH),
        "{result:?}"
    );
    assert!(files_in(work.path()).is_empty());
}

#[tokio::test]
async fn the_ffmpeg_in_use_reads_https() {
    // Proves the pinned Windows build in the `check` workflow.
    assert!(reads_https(&clips::tools(), &CancellationToken::new()).await);
}

/// The lines of `ffmpeg -h protocol=http` that name the address's options.
fn http_help() -> String {
    ADDRESS_REQUESTS
        .iter()
        .filter(|word| word.starts_with('-'))
        .map(|option| format!("  {option:<22} <int64>      .D......... what it does\n"))
        .collect()
}

#[test]
fn https_is_looked_for_among_the_inputs_and_bounded_requests_in_its_help() {
    let listing = "Supported file protocols:\nInput:\n  file\n  http\n  https\nOutput:\n  file\n";
    assert!(lists_input_protocol(listing, "https"));
    assert!(lists_input_protocol(listing, "http"));
    let output_only = "Supported file protocols:\nInput:\n  file\n  http\nOutput:\n  https\n";
    assert!(!lists_input_protocol(output_only, "https"));
    assert!(!lists_input_protocol("", "https"));
    assert!(!lists_input_protocol("Input:\n  httpsx\n", "https"));

    let help = format!(
        "http AVOptions:\n  -seekable          <boolean>    .D......... control seekability\n{}",
        http_help()
    );
    assert!(takes_bounded_requests(&help));
    assert!(!takes_bounded_requests(
        "  -request_size      <int64>      .D......... size (in bytes) of requests\n"
    ));
    assert!(!takes_bounded_requests("  -seekable  <boolean>\n"));
}

#[tokio::test]
async fn the_check_of_https_is_made_once_for_each_ffmpeg() {
    let dir = tempdir();
    let mut tools = clips::tools();
    tools.ffmpeg = dir
        .path()
        .join(format!("reads{}", std::env::consts::EXE_SUFFIX));
    // A stand-in answers every question the same: the protocols and the
    // help of `http` in one.
    let both = format!("Input:\n  https\nOutput:\n{}", http_help());
    let both = both.as_str();
    support::stand_in_at(&tools.ffmpeg, both, "", 0);
    let cancel = CancellationToken::new();
    assert!(reads_https(&tools, &cancel).await);
    // Asked again, the answer kept is given: the program is not run.
    std::fs::remove_file(&tools.ffmpeg).unwrap();
    assert!(reads_https(&tools, &cancel).await);

    tools.ffmpeg = dir
        .path()
        .join(format!("plain{}", std::env::consts::EXE_SUFFIX));
    support::stand_in_at(&tools.ffmpeg, "Input:\n  http\nOutput:\n  https\n", "", 0);
    assert!(!reads_https(&tools, &cancel).await);
    // An older FFmpeg reads https, but cannot bound its requests.
    tools.ffmpeg = dir
        .path()
        .join(format!("older{}", std::env::consts::EXE_SUFFIX));
    support::stand_in_at(&tools.ffmpeg, "Input:\n  https\nOutput:\n", "", 0);
    assert!(!reads_https(&tools, &cancel).await);
    // A run that fails is not kept.
    tools.ffmpeg = dir
        .path()
        .join(format!("absent{}", std::env::consts::EXE_SUFFIX));
    assert!(!reads_https(&tools, &cancel).await);
    support::stand_in_at(&tools.ffmpeg, both, "", 0);
    assert!(reads_https(&tools, &cancel).await);
}

/// A clip ends before a frame's time: shorter than 20 frames' worth, or one
/// frame. The run ends well but writes nothing; it is taken again from the
/// key frame before.
#[tokio::test]
async fn a_frame_after_the_last_is_taken_from_the_key_frame_before() {
    let _encodes = support::heavy().await;
    let clips = Clips::plain();
    let work = tempdir();
    let made = make(file(clips.ramp_clip(1)), &scrub(), work.path())
        .await
        .unwrap();
    assert_eq!((made.width, made.height), (10_240, 288));
    assert_eq!(
        files_in(work.path()),
        [made.path.file_name().unwrap().to_string_lossy()]
    );
    let made = make(file(clips.one_frame()), &thumb(), tempdir().path())
        .await
        .unwrap();
    assert_eq!((made.width, made.height), (512, 288));
}

/// A storage that answers ranges as `Ranges` does, but `status` for every
/// range that starts in the middle half of the file: the probe (the header
/// and the index, at its two ends) passes, and a frame's read fails.
struct MiddleFails {
    ranges: Ranges,
    status: u16,
}

impl Respond for MiddleFails {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        let len = self.ranges.bytes.len() as u64;
        let start = request
            .headers
            .get("range")
            .and_then(|v| v.to_str().ok())
            .and_then(|r| r.strip_prefix("bytes="))
            .and_then(|r| r.split('-').next())
            .and_then(|n| n.parse::<u64>().ok());
        match start {
            Some(start) if (len / 4..len * 3 / 4).contains(&start) => {
                ResponseTemplate::new(self.status)
            }
            _ => self.ranges.respond(request),
        }
    }
}

/// A storage that fails is a download that failed, which "make missing"
/// puts back, never a video the app cannot read; and no detail holds the
/// address.
#[tokio::test]
async fn a_store_that_fails_is_a_download_failure() {
    let _encodes = support::heavy().await;
    let clips = Clips::plain();
    let bytes = std::fs::read(clips.long(20)).unwrap();
    let address = |server: &MockServer| {
        url::Url::parse(&format!("{}/bucket/original?sig=SECRET_SIG", server.uri())).unwrap()
    };
    let check = |result: Result<Made, JobError>, want: &str| match result {
        Err(JobError::Download(detail)) => {
            assert_eq!(detail, want);
            assert!(!detail.contains("SECRET_SIG"));
        }
        other => panic!("{other:?}"),
    };

    // The probe: every answer a 503, then every answer a 403.
    for (status, want) in [(503, STORE_UNREADABLE), (403, STORE_REFUSED)] {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(status))
            .mount(&server)
            .await;
        let work = tempdir();
        check(
            make(Input::Address(address(&server)), &thumb(), work.path()).await,
            want,
        );
        assert!(files_in(work.path()).is_empty());
    }

    // A frame: the probe passes, the read of the middle fails. FFmpeg says
    // only that the file is cut short ("partial file"), never the status.
    for status in [503, 403] {
        let want = STORE_UNREADABLE;
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(MiddleFails {
                ranges: Ranges::new(bytes.clone()),
                status,
            })
            .mount(&server)
            .await;
        let work = tempdir();
        check(
            make(Input::Address(address(&server)), &thumb(), work.path()).await,
            want,
        );
        assert!(files_in(work.path()).is_empty());
    }
}
