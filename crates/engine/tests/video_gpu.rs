//! The GPU: its arguments, the search for one, the fallback to software, and
//! the app's own settings file. No machine these tests run on has a GPU
//! encoder that works (the Mac's FFmpeg has none of the three, the Windows
//! runner's has them and no hardware): the GPU's own arguments are checked
//! as lists only, and only a PC with such a GPU proves them.

#[path = "support/clips.rs"]
mod clips;
mod support;

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use clips::{Clips, probe, streams};
use engine::api::{Codec, Metadata, VideoSettings};
use engine::error::JobError;
use engine::image::Made;
use engine::settings::{self, JobLimits, Limits, Settings};
use engine::tools::Tools;
use engine::tools::run_lines;
use engine::video::{
    Encoder, GpuFound, Skipped, TRIAL_LIMIT, VideoFacts, encode_args, find_gpu, make_video,
    rate_factor, video_target,
};
use serde_json::{Value, json};
use support::{Answer, stand_in_answering};
use tokio_util::sync::CancellationToken;

fn settings(codec: Codec, quality: u8) -> VideoSettings {
    VideoSettings {
        max_width: 1920,
        max_height: 1080,
        codec,
        quality,
        metadata: Metadata::Keep,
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
        hdr: None,
        dolby_vision: None,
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
                // FFmpeg 9.1's `hevc_amf` has no `qp_b`: no B-frames to set.
                let (family, software_codec, tag, qp_b) = match codec {
                    Codec::H264 => ("h264", "libx264", "", format!(" -qp_b {n}")),
                    // Software HEVC never writes Dolby Vision.
                    Codec::Hevc => (
                        "hevc",
                        "libx265 -dolbyvision 0",
                        " -tag:v hvc1",
                        String::new(),
                    ),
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
                            "-c:v {family}_amf -quality quality -rc cqp -qp_i {n} -qp_p {n}{qp_b}{tag} -pix_fmt nv12"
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
    let _encodes = support::alone().await;
    let _clips = Clips::new();
    let tools = clips::tools();
    let data = tempfile::tempdir().expect("a data folder");
    let search = |tools: Tools, cancel: CancellationToken| {
        let data = data.path().to_owned();
        async move { find_gpu(&tools, &data, &cancel, TRIAL_LIMIT).await }
    };
    let started = Instant::now();
    let found = search(tools.clone(), CancellationToken::new()).await;
    assert_eq!(found.encoder, None);
    // Each kind tried says why it is not used, in the tool's own words.
    let names: Vec<&str> = found.skipped.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["NVENC", "Quick Sync", "AMF"], "{found:?}");
    assert!(
        found.skipped.iter().all(|s| !s.reason.is_empty()),
        "{found:?}"
    );
    let took = started.elapsed();
    assert!(took < TRIAL_LIMIT * 3, "the search took {took:?}");
    println!("find_gpu took {took:?}: {:?}", found.skipped);

    // A program that refuses the trial's arguments works no better.
    let refusing = Tools {
        ffmpeg: tools.ffprobe.clone(),
        ..tools.clone()
    };
    let found = search(refusing, CancellationToken::new()).await;
    assert_eq!(found.encoder, None);
    assert_eq!(found.skipped.len(), 3, "{found:?}");

    // A cancel ends it at once, before a trial and during one.
    let cancel = CancellationToken::new();
    cancel.cancel();
    let started = Instant::now();
    assert_eq!(search(tools.clone(), cancel).await.encoder, None);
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
    assert_eq!(search(tools.clone(), cancel).await.encoder, None);
    assert!(started.elapsed() < Duration::from_secs(1));
    firing.await.unwrap();
}

/// What FFmpeg 9.1 writes under `-v error` for NVENC's trial on an NVIDIA
/// driver older than its headers ask (an RTX 4080 SUPER on driver 581.15).
const NVENC_OLD_DRIVER: &str = "[h264_nvenc @ 000001dc250200c0] Driver does not support the required nvenc API version. Required: 13.1 Found: 13.0
[h264_nvenc @ 000001dc250200c0] The minimum required Nvidia driver for nvenc is 610.00 or newer
[vost#0:0/h264_nvenc @ 000001dc2501ebc0] [enc:h264_nvenc @ 000001dc2520d800] Error while opening encoder - maybe incorrect parameters such as bit_rate, rate, width or height.
[vf#0:0 @ 000001dc2521e700] Error sending frames to consumers: Function not implemented
[vf#0:0 @ 000001dc2521e700] Task finished with error: Function not implemented
[out#0/mp4 @ 000001dc255928c0] Nothing was written into output file, because at least one of its streams received no packets.
";

/// What it writes for Quick Sync's trial on a PC without an Intel GPU.
const QSV_NO_INTEL: &str = "[h264_qsv @ 0x7fa1c8f04a80] Error creating a MFX session: -9.
[h264_qsv @ 0x7fa1c8f04a80] The current mfx implementation is not supported, try next mfx implementation.
[h264_qsv @ 0x7fa1c8f04a80] Error creating a MFX session: -9.
[vost#0:0/h264_qsv @ 0x7fa1c8f04600] [enc:h264_qsv @ 0x7fa1c8f05000] Error while opening encoder - maybe incorrect parameters such as bit_rate, rate, width or height.
";

const NVENC_REASON: &str = "Driver does not support the required nvenc API version. Required: 13.1 Found: 13.0 The minimum required Nvidia driver for nvenc is 610.00 or newer";

fn answer<'a>(word: &'a str, stderr: &'a str, code: i32) -> Answer<'a> {
    Answer {
        word,
        stderr,
        code,
        wait_secs: 0,
    }
}

/// The search with a stand-in FFmpeg that answers each trial by its encoder.
async fn search_with(answers: &[Answer<'_>], limit: Duration) -> (GpuFound, tempfile::TempDir) {
    let data = tempfile::tempdir().expect("a data folder");
    let ffmpeg = data
        .path()
        .join(format!("ffmpeg{}", std::env::consts::EXE_SUFFIX));
    stand_in_answering(&ffmpeg, answers);
    let tools = Tools {
        ffmpeg,
        ..Tools::on_path()
    };
    let found = find_gpu(&tools, data.path(), &CancellationToken::new(), limit).await;
    (found, data)
}

fn skipped(name: &str, reason: &str) -> Skipped {
    Skipped {
        name: name.to_owned(),
        reason: reason.to_owned(),
    }
}

#[tokio::test]
async fn find_gpu_says_why_each_kind_before_the_one_taken_is_not_used() {
    let _tools = support::heavy().await;
    let (found, _data) = search_with(
        &[
            answer("h264_nvenc", NVENC_OLD_DRIVER, 1),
            answer("h264_qsv", QSV_NO_INTEL, 1),
            answer("h264_amf", "", 0),
        ],
        TRIAL_LIMIT,
    )
    .await;
    assert_eq!(found.encoder, Some(Encoder::Amf));
    assert_eq!(
        found.skipped,
        [
            skipped("NVENC", NVENC_REASON),
            skipped("Quick Sync", "Error creating a MFX session: -9."),
        ]
    );

    // The first kind passes: nothing failed before it, and no other is tried.
    let (found, _data) = search_with(
        &[
            answer("h264_nvenc", "", 0),
            answer("h264_qsv", QSV_NO_INTEL, 1),
            answer("h264_amf", QSV_NO_INTEL, 1),
        ],
        TRIAL_LIMIT,
    )
    .await;
    assert_eq!(found.encoder, Some(Encoder::Nvenc));
    assert_eq!(found.skipped, []);

    // All fail: none found, three reasons.
    let (found, _data) = search_with(
        &[
            answer("h264_nvenc", NVENC_OLD_DRIVER, 1),
            answer("h264_qsv", QSV_NO_INTEL, 1),
            answer(
                "h264_amf",
                "[h264_amf @ 0x6000] DLL amfrt64.dll failed to open\n[vost#0:0/h264_amf @ 0x6001] Error while opening encoder\n",
                1,
            ),
        ],
        TRIAL_LIMIT,
    )
    .await;
    assert_eq!(found.encoder, None);
    assert_eq!(
        found.skipped,
        [
            skipped("NVENC", NVENC_REASON),
            skipped("Quick Sync", "Error creating a MFX session: -9."),
            skipped("AMF", "DLL amfrt64.dll failed to open"),
        ]
    );
}

#[tokio::test]
async fn a_trial_ended_by_its_limit_says_so() {
    let _tools = support::heavy().await;
    let started = Instant::now();
    let (found, _data) = search_with(
        &[
            Answer {
                word: "h264_nvenc",
                stderr: "",
                code: 0,
                wait_secs: 60,
            },
            answer("h264_qsv", "", 0),
        ],
        // Short beside the stand-in's minute, and long enough that a freshly
        // built program on a loaded machine starts and ends within it.
        Duration::from_secs(5),
    )
    .await;
    assert!(
        started.elapsed() < Duration::from_secs(40),
        "{:?}",
        started.elapsed()
    );
    assert_eq!(found.encoder, Some(Encoder::Qsv));
    assert_eq!(
        found.skipped,
        [skipped("NVENC", "the trial did not finish in 20 seconds")]
    );
}

#[tokio::test]
async fn a_reason_is_cut_and_never_names_the_data_folder() {
    let _tools = support::heavy().await;
    let long = format!("[h264_nvenc @ 0x1] {}\n", "x".repeat(2_000));
    let data = tempfile::tempdir().expect("a data folder");
    let library = data.path().join("tools").join("nvcuda.dll");
    let naming = format!("[h264_qsv @ 0x2] Cannot load {}\n", library.display());
    let ffmpeg = data
        .path()
        .join(format!("ffmpeg{}", std::env::consts::EXE_SUFFIX));
    stand_in_answering(
        &ffmpeg,
        &[
            answer("h264_nvenc", &long, 1),
            answer("h264_qsv", &naming, 1),
            answer("h264_amf", "", 0),
        ],
    );
    let tools = Tools {
        ffmpeg,
        ..Tools::on_path()
    };
    let found = find_gpu(&tools, data.path(), &CancellationToken::new(), TRIAL_LIMIT).await;
    assert_eq!(found.encoder, Some(Encoder::Amf));
    assert_eq!(found.skipped[0].reason, "x".repeat(300));
    let sep = std::path::MAIN_SEPARATOR;
    assert_eq!(
        found.skipped[1].reason,
        format!("Cannot load <data folder>{sep}tools{sep}nvcuda.dll")
    );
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
        &JobLimits::NONE,
        &|_| {},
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

/// The progress of each encode that ran: each starts by reporting 0, and
/// the tool's own progress is reported only above 0.
fn runs(progress: &[f32]) -> Vec<&[f32]> {
    assert_eq!(progress.first(), Some(&0.0), "{progress:?}");
    let starts: Vec<usize> = (0..progress.len())
        .filter(|&i| progress[i] == 0.0)
        .collect();
    let ends = starts[1..].iter().copied().chain([progress.len()]);
    starts
        .iter()
        .zip(ends)
        .map(|(&s, e)| &progress[s..e])
        .collect()
}

/// Whether one run's progress only rises.
fn rises(run: &[f32]) -> bool {
    run.windows(2).all(|w| w[0] <= w[1])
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
    let _encodes = support::heavy().await;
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
    let each = runs(progress);
    assert_eq!(each.len(), 2, "{progress:?}");
    // What the GPU's run said before it failed depends on the machine (the
    // Windows runner's NVENC reports a little, then finds no hardware); the
    // software run starts at 0 again and only rises, to the end.
    assert!(each.iter().all(|run| rises(run)), "{progress:?}");
    assert_eq!(each[1].last(), Some(&1.0), "{progress:?}");

    // A tool that always fails: two runs, and the software run's first
    // error line.
    let refusing = Tools {
        ffmpeg: tools.ffprobe.clone(),
        ..tools.clone()
    };
    let outcome = make(&clips, &refusing, &base, &recipe, Some(Encoder::Nvenc)).await;
    let cancel = CancellationToken::new();
    let facts = engine::video::probe(&tools, &base, &cancel, None)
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
    let first: String = String::from_utf8_lossy(&said.stderr)
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .expect("a first line")
        .chars()
        .take(200)
        .collect();
    match &outcome.result {
        Err(JobError::Encoder(detail)) => assert_eq!(detail, &first),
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
    let _encodes = support::heavy().await;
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
    assert_eq!(runs(&outcome.progress).len(), 1, "{:?}", outcome.progress);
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
        let switch = Settings {
            force_software: on,
            ..Settings::default()
        };
        settings::save(dir.path(), &switch).expect("saved");
        assert_eq!(settings::load(dir.path()).force_software, on);
        let kept: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        // No limit is no key.
        assert_eq!(kept, json!({ "forceSoftware": on }));
        // Written whole and renamed: no other file is left.
        assert_eq!(files_in(dir.path()), ["settings.json"]);
    }
}

#[test]
fn the_limits_survive() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("settings.json");
    // A fresh install has none.
    assert_eq!(settings::load(dir.path()).limits, Limits::default());
    assert_eq!(
        Limits::default(),
        Limits {
            max_megapixels: None,
            image_minutes: None,
            video_hours: None,
            quiet_minutes: None,
            gpu_failures: None,
        }
    );

    // The five, kept and read back.
    let limits = Limits {
        max_megapixels: Some(50),
        image_minutes: Some(10),
        video_hours: Some(12),
        quiet_minutes: Some(1_000_000),
        gpu_failures: Some(1),
    };
    let both = Settings {
        force_software: true,
        limits,
        ..Settings::default()
    };
    settings::save(dir.path(), &both).expect("saved");
    assert_eq!(settings::load(dir.path()), both);
    let kept: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    assert_eq!(
        kept,
        json!({
            "forceSoftware": true, "maxMegapixels": 50, "imageMinutes": 10,
            "videoHours": 12, "quietMinutes": 1_000_000, "gpuFailures": 1,
        })
    );
    assert_eq!(files_in(dir.path()), ["settings.json"]);

    // A missing key is no limit; 0, a negative number, a string, a fraction
    // or a huge number is no limit too, and the other keys are still read.
    // The file is left as it is.
    let cases: [(&str, Limits); 4] = [
        (
            r#"{"forceSoftware": true, "videoHours": 3}"#,
            Limits {
                video_hours: Some(3),
                ..Limits::default()
            },
        ),
        (
            r#"{"maxMegapixels": 0, "imageMinutes": -5, "videoHours": "12", "quietMinutes": 2.5, "gpuFailures": 4}"#,
            Limits {
                gpu_failures: Some(4),
                ..Limits::default()
            },
        ),
        (
            r#"{"maxMegapixels": 1e30, "imageMinutes": 18446744073709551616, "videoHours": 4294967296, "quietMinutes": 1000001, "gpuFailures": null}"#,
            Limits::default(),
        ),
        (
            r#"{"maxMegapixels": [1], "imageMinutes": {"n": 1}, "videoHours": true, "quietMinutes": 7}"#,
            Limits {
                quiet_minutes: Some(7),
                ..Limits::default()
            },
        ),
    ];
    for (text, expected) in cases {
        std::fs::write(&file, text).unwrap();
        assert_eq!(settings::load(dir.path()).limits, expected, "{text}");
        assert_eq!(std::fs::read(&file).unwrap(), text.as_bytes());
    }
    // A key of nonsense spares the others.
    std::fs::write(&file, r#"{"forceSoftware": "yes", "gpuFailures": 2}"#).unwrap();
    let read = settings::load(dir.path());
    assert!(!read.force_software);
    assert_eq!(read.limits.gpu_failures, Some(2));
}

#[test]
fn a_file_of_nonsense_is_the_default() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("settings.json");

    // A file of nonsense is the default, and is left as it is.
    for nonsense in [
        &b"not json {"[..],
        br#"{"forceSoftware": "yes"}"#,
        b"[true]",
        b"[true, 5]",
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
                force_software: true,
                ..Settings::default()
            }
        )
        .is_err()
    );
    assert_eq!(settings::load(&in_the_way), Settings::default());
}

#[tokio::test]
async fn a_cancel_during_the_retry_is_not_tried_again() {
    let _encodes = support::heavy().await;
    let clips = Clips::new();
    let work = clips.dir().join("work");
    std::fs::create_dir(&work).expect("the work directory");
    let cancel = CancellationToken::new();
    let seen = Mutex::new(Vec::new());
    // Fired at the software run's first progress above zero: the second run,
    // after its start. (A GPU run may report some before it fails.)
    let on_progress = |share: f32| {
        let mut seen = seen.lock().unwrap();
        seen.push(share);
        if share > 0.0 && seen.iter().filter(|p| **p == 0.0).count() == 2 {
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
        &JobLimits::NONE,
        &|_| {},
    )
    .await;
    assert!(matches!(result, Err(JobError::Cancelled)), "{result:?}");
    let seen = seen.into_inner().unwrap();
    assert_eq!(runs(&seen).len(), 2, "{seen:?}");
    assert!(
        files_in(&work).is_empty(),
        "left behind: {:?}",
        files_in(&work)
    );
}

#[tokio::test]
async fn a_gpu_encode_past_its_limit_is_made_in_software() {
    let _encodes = support::heavy().await;
    // A GPU encode that hangs (a driver that never answers) ends at its limit
    // like any encoder error, and the video is made once more in software,
    // under the same limit. Here each encode's limit is a millisecond, which
    // no run of the tool reaches the end of; the probes have none.
    let clips = Clips::new();
    let work = clips.dir().join("work");
    std::fs::create_dir(&work).expect("the work directory");
    let seen = Mutex::new(Vec::new());
    let result = make_video(
        &clips::tools(),
        &clips.base(),
        &settings(Codec::H264, 60),
        Some(Encoder::Nvenc),
        &work,
        &|p| seen.lock().unwrap().push(p),
        &CancellationToken::new(),
        &JobLimits {
            video_encode: Some(Duration::from_millis(1)),
            ..JobLimits::NONE
        },
        &|_| {},
    )
    .await;
    // Both runs past their limit: the limit is what each run ended with, and
    // the second is what the job says.
    match result {
        Err(JobError::Encoder(detail)) => assert_eq!(detail, "the tool took too long"),
        other => panic!("{other:?}"),
    }
    assert_eq!(seen.into_inner().unwrap(), [0.0, 0.0], "two runs");
    assert!(files_in(&work).is_empty(), "{:?}", files_in(&work));

    // With no limit, as a fresh install has it, neither run is ended: the
    // GPU's fails on its own here and the software's makes the video.
    assert_eq!(
        JobLimits::from(&Limits::default()),
        JobLimits::NONE,
        "no limit is built in"
    );
    let outcome = make(
        &clips,
        &clips::tools(),
        &clips.base(),
        &settings(Codec::H264, 60),
        Some(Encoder::Nvenc),
    )
    .await;
    let video = video_of(&outcome);
    assert!(made_by(&video).ends_with("libx264"), "{video}");
    assert_eq!(runs(&outcome.progress).len(), 2, "{:?}", outcome.progress);
}

#[test]
fn the_settings_become_the_limits_of_a_job() {
    let limits = Limits {
        max_megapixels: Some(50),
        image_minutes: Some(10),
        video_hours: Some(12),
        quiet_minutes: Some(3),
        gpu_failures: Some(2),
    };
    let hours = Some(Duration::from_secs(12 * 60 * 60));
    assert_eq!(
        JobLimits::from(&limits),
        JobLimits {
            max_pixels: Some(50_000_000),
            image_tool: Some(Duration::from_secs(10 * 60)),
            video_probe: hours,
            video_encode: hours,
            quiet: Some(Duration::from_secs(3 * 60)),
        }
    );
    // The largest value the screen takes still fits.
    let most = Limits {
        max_megapixels: Some(1_000_000),
        video_hours: Some(1_000_000),
        ..Limits::default()
    };
    let job = JobLimits::from(&most);
    assert_eq!(job.max_pixels, Some(1_000_000_000_000));
    assert_eq!(
        job.video_encode,
        Some(Duration::from_secs(1_000_000 * 60 * 60))
    );
}

#[test]
fn the_runs_are_told_apart() {
    // As the Windows runner reported it: NVENC said a little, then failed.
    let seen = [0.0, 0.0533335, 0.0, 1.0, 1.0];
    let each = runs(&seen);
    assert_eq!(each, [&seen[..2], &seen[2..]]);
    assert!(each.iter().all(|run| rises(run)));
    assert!(!rises(&seen));
}

#[tokio::test]
async fn a_tool_that_goes_quiet_is_ended() {
    let _encodes = support::alone().await;
    // A stand-in that waits 37 seconds without a word, given half a second of
    // quiet: it is ended long before its own end or the limit.
    let (program, args): (&str, Vec<OsString>) = if cfg!(windows) {
        (
            "powershell",
            vec!["-Command".into(), "Start-Sleep -Seconds 37".into()],
        )
    } else {
        ("sleep", vec!["37".into()])
    };
    let started = Instant::now();
    let ran = tokio::time::timeout(
        Duration::from_secs(30),
        run_lines(
            Path::new(program),
            &args,
            &CancellationToken::new(),
            None,
            Some(Duration::from_millis(500)),
            &|_| true,
        ),
    )
    .await
    .expect("the quiet ends the tool");
    match ran {
        Err(JobError::Encoder(detail)) => assert_eq!(detail, "the tool stopped answering"),
        other => panic!("{:?}", other.map(|r| r.ok)),
    }
    assert!(started.elapsed() < Duration::from_secs(30));

    // FFmpeg reading four seconds of its test picture at its own speed
    // (`-re`) writes a block of progress every half second: with two
    // seconds of quiet allowed, its moving `out_time_us` keeps it alive to
    // its end; the same lines not counted as progress end it at two seconds.
    let tools = clips::tools();
    let paced: Vec<OsString> = [
        "-hide_banner",
        "-nostdin",
        "-v",
        "error",
        "-re",
        "-f",
        "lavfi",
        "-i",
        "testsrc2=size=64x64:rate=10:duration=4",
        "-progress",
        "pipe:1",
        "-f",
        "null",
        "-",
    ]
    .map(OsString::from)
    .to_vec();
    let quiet = Some(Duration::from_secs(2));
    let ran = run_lines(
        &tools.ffmpeg,
        &paced,
        &CancellationToken::new(),
        None,
        quiet,
        &|line| line.starts_with("out_time_us="),
    )
    .await;
    assert!(ran.as_ref().is_ok_and(|r| r.ok), "{ran:?}");
    let ran = run_lines(
        &tools.ffmpeg,
        &paced,
        &CancellationToken::new(),
        None,
        quiet,
        &|_| false,
    )
    .await;
    match ran {
        Err(JobError::Encoder(detail)) => assert_eq!(detail, "the tool stopped answering"),
        other => panic!("{:?}", other.map(|r| r.ok)),
    }

    // With no quiet limit, the same lines that never count as progress, and
    // a stand-in that says nothing for a second, run to their end.
    let ran = run_lines(
        &tools.ffmpeg,
        &paced,
        &CancellationToken::new(),
        None,
        None,
        &|_| false,
    )
    .await;
    assert!(ran.as_ref().is_ok_and(|r| r.ok), "{ran:?}");
    let (program, args): (&str, Vec<OsString>) = if cfg!(windows) {
        (
            "powershell",
            vec!["-Command".into(), "Start-Sleep -Seconds 1".into()],
        )
    } else {
        ("sleep", vec!["1".into()])
    };
    let ran = run_lines(
        Path::new(program),
        &args,
        &CancellationToken::new(),
        None,
        None,
        &|_| false,
    )
    .await;
    assert!(ran.as_ref().is_ok_and(|r| r.ok), "{ran:?}");
}

#[tokio::test]
async fn a_gpu_encode_that_goes_quiet_is_made_in_software() {
    let _encodes = support::heavy().await;
    // A quiet limit of a millisecond: no run says a word of progress in it.
    // The GPU's run is ended and made again in software, whose run is ended
    // the same way, and that is what the job says.
    let clips = Clips::new();
    let work = clips.dir().join("work");
    std::fs::create_dir(&work).expect("the work directory");
    let seen = Mutex::new(Vec::new());
    let ended = Mutex::new(Vec::new());
    let result = make_video(
        &clips::tools(),
        &clips.base(),
        &settings(Codec::H264, 60),
        Some(Encoder::Nvenc),
        &work,
        &|p| seen.lock().unwrap().push(p),
        &CancellationToken::new(),
        &JobLimits {
            quiet: Some(Duration::from_millis(1)),
            ..JobLimits::NONE
        },
        &|made_it| ended.lock().unwrap().push(made_it),
    )
    .await;
    match result {
        Err(JobError::Encoder(detail)) => assert_eq!(detail, "the tool stopped answering"),
        other => panic!("{other:?}"),
    }
    assert_eq!(seen.into_inner().unwrap(), [0.0, 0.0], "two runs");
    // The GPU's run is counted as a failure of the GPU.
    assert_eq!(ended.into_inner().unwrap(), [false]);
    assert!(files_in(&work).is_empty(), "{:?}", files_in(&work));
}
