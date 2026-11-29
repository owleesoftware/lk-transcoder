//! The GPU: its arguments, the search for one, the fallback to software, and
//! the app's own settings file. No machine these tests run on has a GPU
//! encoder that works (the Mac's FFmpeg has none of the three, the Windows
//! runner's has them and no hardware): the GPU's own arguments are checked
//! as lists only, and only a PC with such a GPU proves them.

#[path = "support/clips.rs"]
mod clips;

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use clips::{Clips, probe, streams};
use engine::api::{Codec, VideoSettings};
use engine::error::JobError;
use engine::image::Made;
use engine::settings::{self, Settings};
use engine::tools::Tools;
use engine::video::{
    Encoder, TRIAL_LIMIT, VideoFacts, encode_args, find_gpu, make_video, rate_factor, video_target,
};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

fn settings(codec: Codec, quality: u8) -> VideoSettings {
    VideoSettings {
        max_width: 1920,
        max_height: 1080,
        codec,
        quality,
    }
}

fn facts(width: u32, height: u32) -> VideoFacts {
    VideoFacts {
        width,
        height,
        rotation: 0,
        codec: Codec::H264,
        pixel_format: "yuv420p".to_owned(),
        range: None,
        primaries: None,
        transfer: None,
        matrix: None,
        has_audio: true,
        duration: 2.0,
        video_duration: Some(2.0),
    }
}

fn strings(args: &[OsString]) -> Vec<String> {
    args.iter()
        .map(|a| a.to_str().expect("UTF-8").to_owned())
        .collect()
}

#[test]
fn gpu_args_table() {
    assert_eq!(Encoder::Software.name(), None);
    assert_eq!(Encoder::Nvenc.name(), Some("NVENC"));
    assert_eq!(Encoder::Qsv.name(), Some("QSV"));
    assert_eq!(Encoder::Amf.name(), Some("AMF"));

    let source = Path::new("/data/cache/3f2a9c");
    let out = Path::new("/data/work/out.mp4");
    let plain = facts(640, 360);
    let tagged = VideoFacts {
        range: Some("tv".to_owned()),
        primaries: Some("bt709".to_owned()),
        transfer: Some("bt709".to_owned()),
        matrix: Some("bt709".to_owned()),
        ..plain.clone()
    };
    for facts in [&plain, &tagged] {
        for (target, quality) in [((640, 360), 60), ((320, 180), 100)] {
            for codec in [Codec::H264, Codec::Hevc] {
                let recipe = settings(codec, quality);
                let n = rate_factor(codec, quality).max(1);
                let (family, software_codec, tag) = match codec {
                    Codec::H264 => ("h264", "libx264", ""),
                    Codec::Hevc => ("hevc", "libx265", " -tag:v hvc1"),
                };
                let software = strings(&encode_args(
                    facts,
                    &recipe,
                    target,
                    Encoder::Software,
                    source,
                    out,
                ))
                .join(" ");
                let software_video =
                    format!("-c:v {software_codec} -preset medium -crf {n}{tag} -pix_fmt yuv420p");
                assert!(software.contains(&software_video), "{software}");
                let table = [
                    (
                        Encoder::Nvenc,
                        format!(
                            "-c:v {family}_nvenc -preset p5 -rc vbr -cq {n} -b:v 0{tag} -pix_fmt yuv420p"
                        ),
                    ),
                    (
                        Encoder::Qsv,
                        format!(
                            "-c:v {family}_qsv -preset medium -global_quality {n}{tag} -pix_fmt nv12"
                        ),
                    ),
                    (
                        Encoder::Amf,
                        format!(
                            "-c:v {family}_amf -quality quality -rc cqp -qp_i {n} -qp_p {n}{tag} -pix_fmt nv12"
                        ),
                    ),
                ];
                for (encoder, video) in table {
                    let args = strings(&encode_args(facts, &recipe, target, encoder, source, out));
                    assert_eq!(
                        args.join(" "),
                        software.replace(&software_video, &video),
                        "{encoder:?} {codec:?}"
                    );
                    assert!(!args.iter().any(|a| a == "-crf"), "{args:?}");
                }
            }
        }
    }
}

#[tokio::test]
async fn find_gpu_on_a_machine_without_one() {
    let _clips = Clips::new();
    let tools = clips::tools();
    let started = Instant::now();
    assert_eq!(find_gpu(&tools, &CancellationToken::new()).await, None);
    let took = started.elapsed();
    assert!(took < TRIAL_LIMIT * 3, "the search took {took:?}");
    println!("find_gpu took {took:?}");

    // A program that refuses the trial's arguments works no better.
    let refusing = Tools {
        ffmpeg: tools.ffprobe.clone(),
        ..tools.clone()
    };
    assert_eq!(find_gpu(&refusing, &CancellationToken::new()).await, None);

    // A cancel ends it at once, before a trial and during one.
    let cancel = CancellationToken::new();
    cancel.cancel();
    let started = Instant::now();
    assert_eq!(find_gpu(&tools, &cancel).await, None);
    assert!(started.elapsed() < Duration::from_millis(100));
    let cancel = CancellationToken::new();
    let firing = {
        let cancel = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(5)).await;
            cancel.cancel();
        })
    };
    let started = Instant::now();
    assert_eq!(find_gpu(&tools, &cancel).await, None);
    assert!(started.elapsed() < Duration::from_secs(1));
    firing.await.unwrap();
}

/// What a run of `make_video` gave, with every progress value it reported.
struct Outcome {
    result: Result<Made, JobError>,
    progress: Vec<f32>,
    work: PathBuf,
}

async fn make(
    clips: &Clips,
    tools: &Tools,
    source: &Path,
    recipe: &VideoSettings,
    gpu: Option<Encoder>,
) -> Outcome {
    let work = clips.dir().join(format!("work {}", next_number()));
    std::fs::create_dir(&work).expect("the work directory");
    let seen = Mutex::new(Vec::new());
    let result = make_video(
        tools,
        source,
        recipe,
        gpu,
        &work,
        &|p| seen.lock().unwrap().push(p),
        &CancellationToken::new(),
    )
    .await;
    Outcome {
        result,
        progress: seen.into_inner().unwrap(),
        work,
    }
}

fn next_number() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

fn files_in(dir: &Path) -> Vec<String> {
    std::fs::read_dir(dir)
        .expect("the directory")
        .map(|e| {
            e.expect("an entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect()
}

/// How many encodes ran: each starts by reporting 0, and the tool's own
/// progress is reported only above 0.
fn runs(progress: &[f32]) -> usize {
    progress.iter().filter(|p| **p == 0.0).count()
}

/// The only video stream of the result, which must be `out.mp4` alone.
fn video_of(outcome: &Outcome) -> Value {
    let made = outcome.result.as_ref().expect("a result");
    assert_eq!(made.path, outcome.work.join("out.mp4"));
    assert_eq!(files_in(&outcome.work), ["out.mp4"]);
    assert_eq!(
        outcome.progress.last(),
        Some(&1.0),
        "{:?}",
        outcome.progress
    );
    let found = streams(&probe(&made.path), "video");
    assert_eq!(found.len(), 1);
    found[0].clone()
}

fn made_by(video: &Value) -> &str {
    video["tags"]["encoder"].as_str().unwrap_or("")
}

#[tokio::test]
async fn gpu_failure_retries_in_software() {
    let clips = Clips::new();
    let tools = clips::tools();
    let base = clips.base();
    let recipe = settings(Codec::H264, 60);

    // NVENC is missing here (or has no hardware): the encode is made again
    // in software, its progress from the start once more.
    let outcome = make(&clips, &tools, &base, &recipe, Some(Encoder::Nvenc)).await;
    let video = video_of(&outcome);
    assert_eq!(video["codec_name"], "h264");
    assert_eq!(
        (video["width"].as_u64(), video["height"].as_u64()),
        (Some(640), Some(360))
    );
    assert!(made_by(&video).ends_with("libx264"), "{video}");
    let progress = &outcome.progress;
    assert_eq!(runs(progress), 2, "{progress:?}");
    // The GPU's run said nothing before it failed; the software run starts at 0.
    assert_eq!(progress[..2], [0.0, 0.0], "{progress:?}");
    assert!(
        progress[1..].windows(2).all(|w| w[0] <= w[1]),
        "{progress:?}"
    );

    // A tool that always fails: two runs, and the software run's last line.
    let refusing = Tools {
        ffmpeg: tools.ffprobe.clone(),
        ..tools.clone()
    };
    let outcome = make(&clips, &refusing, &base, &recipe, Some(Encoder::Nvenc)).await;
    let cancel = CancellationToken::new();
    let facts = engine::video::probe(&tools, &base, &cancel)
        .await
        .expect("the facts");
    let software = encode_args(
        &facts,
        &recipe,
        video_target(&facts, &recipe),
        Encoder::Software,
        &base,
        &outcome.work.join("out.mp4"),
    );
    let said = Command::new(&tools.ffprobe)
        .args(&software)
        .output()
        .expect("ffprobe");
    assert!(!said.status.success());
    let last: String = String::from_utf8_lossy(&said.stderr)
        .lines()
        .map(str::trim)
        .rfind(|l| !l.is_empty())
        .expect("a last line")
        .chars()
        .take(200)
        .collect();
    match &outcome.result {
        Err(JobError::Encoder(detail)) => assert_eq!(detail, &last),
        other => panic!("{other:?}"),
    }
    assert_eq!(outcome.progress, [0.0, 0.0], "two runs");
    assert!(
        files_in(&outcome.work).is_empty(),
        "{:?}",
        files_in(&outcome.work)
    );
}

#[tokio::test]
async fn full_range_stays_in_software() {
    let clips = Clips::new();
    let outcome = make(
        &clips,
        &clips::tools(),
        &clips.full_range(),
        &settings(Codec::H264, 60),
        Some(Encoder::Nvenc),
    )
    .await;
    let video = video_of(&outcome);
    assert_eq!(runs(&outcome.progress), 1, "{:?}", outcome.progress);
    assert!(made_by(&video).ends_with("libx264"), "{video}");
    assert_eq!(video["pix_fmt"], "yuvj420p");
    assert_eq!(video["color_range"], "pc");
}

#[test]
fn settings_survive() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("settings.json");
    // None yet: the default.
    assert_eq!(settings::load(dir.path()), Settings::default());
    assert!(!Settings::default().force_software);

    for on in [true, false] {
        settings::save(dir.path(), &Settings { force_software: on }).expect("saved");
        assert_eq!(settings::load(dir.path()).force_software, on);
        let kept: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        assert_eq!(kept, json!({ "forceSoftware": on }));
        // Written whole and renamed: no other file is left.
        assert_eq!(files_in(dir.path()), ["settings.json"]);
    }

    // A file of nonsense is the default, and is left as it is.
    for nonsense in [
        &b"not json {"[..],
        br#"{"forceSoftware": "yes"}"#,
        b"[true]",
        b"",
    ] {
        std::fs::write(&file, nonsense).unwrap();
        assert_eq!(settings::load(dir.path()), Settings::default());
        assert_eq!(std::fs::read(&file).unwrap(), nonsense);
    }

    // A data directory that is a file cannot hold one.
    let in_the_way = dir.path().join("a file");
    std::fs::write(&in_the_way, b"x").unwrap();
    assert!(
        settings::save(
            &in_the_way,
            &Settings {
                force_software: true
            }
        )
        .is_err()
    );
    assert_eq!(settings::load(&in_the_way), Settings::default());
}

#[tokio::test]
async fn a_cancel_during_the_retry_is_not_tried_again() {
    let clips = Clips::new();
    let work = clips.dir().join("work");
    std::fs::create_dir(&work).expect("the work directory");
    let cancel = CancellationToken::new();
    let seen = Mutex::new(Vec::new());
    // Fired at the software run's first progress above zero.
    let on_progress = |share: f32| {
        seen.lock().unwrap().push(share);
        if share > 0.0 {
            cancel.cancel();
        }
    };
    let result = make_video(
        &clips::tools(),
        &clips.sized(1920, 1080),
        &settings(Codec::Hevc, 60),
        Some(Encoder::Nvenc),
        &work,
        &on_progress,
        &cancel,
    )
    .await;
    assert!(matches!(result, Err(JobError::Cancelled)), "{result:?}");
    let seen = seen.into_inner().unwrap();
    assert_eq!(runs(&seen), 2, "{seen:?}");
    assert!(
        files_in(&work).is_empty(),
        "left behind: {:?}",
        files_in(&work)
    );
}
