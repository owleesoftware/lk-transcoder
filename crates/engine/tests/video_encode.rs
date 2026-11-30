#[path = "support/clips.rs"]
mod clips;
mod support;

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use clips::{
    CREATED, Clips, MAKE, display_matrix, duration, first_frame_side_data, is_mirror, luma_means,
    probe, run_ffprobe, streams,
};
use engine::api::{Codec, Metadata, VideoSettings};
use engine::error::JobError;
use engine::image::Made;
use engine::settings::JobLimits;
use engine::tools::Tools;
use engine::video::{
    Encoder, Hdr, VideoFacts, check_result, encode_args, make_video, rate_factor, video_target,
};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

fn settings(max_width: u32, max_height: u32, codec: Codec) -> VideoSettings {
    VideoSettings {
        max_width,
        max_height,
        codec,
        quality: 60,
        metadata: Metadata::Keep,
    }
}

/// The facts of a plain clip of these stored sides and rotation, no colour tag.
fn facts(width: u32, height: u32, rotation: u16) -> VideoFacts {
    VideoFacts {
        width,
        height,
        rotation,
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

/// The argument after `name`, when `name` is there.
fn after<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    let at = args.iter().position(|a| a == name)?;
    args.get(at + 1).map(String::as_str)
}

#[test]
fn rate_factor_table() {
    let table = [
        (Codec::H264, 100, 11),
        (Codec::H264, 60, 27),
        (Codec::H264, 50, 31),
        (Codec::H264, 1, 51),
        (Codec::Hevc, 100, 15),
        (Codec::Hevc, 60, 31),
        (Codec::Hevc, 10, 51),
        (Codec::Hevc, 1, 51),
    ];
    for (codec, quality, expected) in table {
        assert_eq!(rate_factor(codec, quality), expected, "{codec:?} {quality}");
    }
}

#[test]
fn video_target_table() {
    let h264 = |w, h| settings(w, h, Codec::H264);
    let table = [
        (facts(1920, 1080, 0), h264(1280, 1280), (1280, 720)),
        // Limits on the picture as displayed, 1080 by 1920; the size as stored.
        (facts(1920, 1080, 90), h264(720, 1280), (1280, 720)),
        (facts(1920, 1080, 0), h264(1000, 1000), (1000, 562)),
        (facts(640, 360, 0), h264(1920, 1080), (640, 360)),
        (facts(1920, 1080, 0), h264(3, 3), (2, 2)),
        (facts(1921, 1081, 0), h264(10_000, 10_000), (1920, 1080)),
    ];
    for (facts, settings, expected) in table {
        assert_eq!(
            video_target(&facts, &settings),
            expected,
            "{facts:?} in {settings:?}"
        );
    }
}

#[test]
fn encode_args_table() {
    let source = Path::new("/data/cache/3f2a9c");
    let out = Path::new("/data/work/out.mp4");
    let plain = facts(640, 360, 0);
    let h264 = settings(1920, 1080, Codec::H264);
    let args = strings(&encode_args(
        &plain,
        &h264,
        (640, 360),
        Encoder::Software,
        source,
        out,
    ));
    let expected = "-hide_banner -nostdin -v error -y -noautorotate -i /data/cache/3f2a9c \
        -map 0:V:0 -map 0:a:0? -dn -sn -map_chapters -1 -map_metadata 0 \
        -c:v libx264 -preset medium -crf 27 -pix_fmt yuv420p \
        -fps_mode passthrough -enc_time_base demux -c:a copy \
        -movflags +faststart+use_metadata_tags -write_tmcd 0 \
        -progress pipe:1 -nostats /data/work/out.mp4";
    assert_eq!(args.join(" "), expected);

    let hevc = strings(&encode_args(
        &plain,
        &settings(1920, 1080, Codec::Hevc),
        (640, 360),
        Encoder::Software,
        source,
        out,
    ));
    assert_eq!(after(&hevc, "-c:v"), Some("libx265"));
    // Only a Dolby Vision source has `-dolbyvision 0`: an FFmpeg of one's
    // own older than 7.1 has no such option.
    assert_eq!(after(&hevc, "libx265"), Some("-preset"));
    assert!(!hevc.iter().any(|a| a == "-dolbyvision"));
    assert_eq!(after(&hevc, "-crf"), Some("31"));
    assert_eq!(after(&hevc, "-tag:v"), Some("hvc1"));
    assert_eq!(after(&args, "-tag:v"), None);

    // A smaller target has the one scale, and no path in it.
    let smaller = strings(&encode_args(
        &plain,
        &h264,
        (320, 180),
        Encoder::Software,
        source,
        out,
    ));
    assert_eq!(after(&smaller, "-vf"), Some("scale=320:180:flags=lanczos"));
    assert_eq!(smaller.iter().filter(|a| *a == "-vf").count(), 1);
    assert_eq!(after(&args, "-vf"), None);

    // The source's own pixel format and colour tags, each one it has.
    let colour = [
        "-color_range",
        "-color_primaries",
        "-color_trc",
        "-colorspace",
    ];
    for name in colour {
        assert_eq!(after(&args, name), None, "{name}");
    }
    let tagged = VideoFacts {
        pixel_format: "yuvj420p".to_owned(),
        range: Some("pc".to_owned()),
        primaries: Some("bt709".to_owned()),
        transfer: Some("smpte170m".to_owned()),
        matrix: Some("bt470bg".to_owned()),
        ..plain.clone()
    };
    let all = strings(&encode_args(
        &tagged,
        &h264,
        (640, 360),
        Encoder::Software,
        source,
        out,
    ));
    assert_eq!(after(&all, "-pix_fmt"), Some("yuvj420p"));
    let values: Vec<Option<&str>> = colour.iter().map(|name| after(&all, name)).collect();
    assert_eq!(
        values,
        [
            Some("pc"),
            Some("bt709"),
            Some("smpte170m"),
            Some("bt470bg")
        ]
    );
    let only_range = VideoFacts {
        range: Some("tv".to_owned()),
        ..plain.clone()
    };
    let one = strings(&encode_args(
        &only_range,
        &h264,
        (640, 360),
        Encoder::Software,
        source,
        out,
    ));
    assert_eq!(after(&one, "-color_range"), Some("tv"));
    assert_eq!(after(&one, "-colorspace"), None);

    // Neither the recipe's name nor the asset's is anywhere: the paths are
    // the app's own, and a relative one is given a `./`.
    for arg in args.iter().chain(&hevc).chain(&all) {
        assert!(
            !arg.contains("Holiday") && !arg.contains("Web 720"),
            "{arg}"
        );
    }
    let relative = strings(&encode_args(
        &plain,
        &h264,
        (640, 360),
        Encoder::Software,
        Path::new("-odd name.mp4"),
        Path::new("work/out.mp4"),
    ));
    // `./` on a Mac, `.\` on Windows.
    let dotted = |p: &str| Path::new(".").join(p).to_str().unwrap().to_owned();
    assert_eq!(
        after(&relative, "-i"),
        Some(dotted("-odd name.mp4").as_str())
    );
    assert_eq!(relative.last(), Some(&dotted("work/out.mp4")));
}

/// What a run of `make_video` gave, with every progress value it reported.
struct Outcome {
    result: Result<Made, JobError>,
    progress: Vec<f32>,
    work: PathBuf,
}

async fn make(clips: &Clips, source: &Path, settings: &VideoSettings) -> Outcome {
    make_using(&clips::tools(), clips, source, settings).await
}

async fn make_using(
    tools: &Tools,
    clips: &Clips,
    source: &Path,
    settings: &VideoSettings,
) -> Outcome {
    let work = clips.dir().join(format!("work {}", next_number()));
    std::fs::create_dir(&work).expect("the work directory");
    let seen = Mutex::new(Vec::new());
    let result = make_video(
        tools,
        source,
        settings,
        None,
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

/// A name no other work directory of the test has.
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

/// The result, which must be `work/out.mp4` alone, as a video/mp4.
fn result_of(outcome: &Outcome) -> &Made {
    let made = outcome.result.as_ref().expect("a result");
    assert_eq!(made.path, outcome.work.join("out.mp4"));
    assert_eq!(made.content_type, "video/mp4");
    assert_eq!(
        made.size,
        std::fs::metadata(&made.path).expect("the result").len()
    );
    assert_eq!(files_in(&outcome.work), ["out.mp4"]);
    // The tool's own last word on its progress, then the end of the job.
    assert!(outcome.progress.len() >= 2, "{:?}", outcome.progress);
    assert_eq!(
        outcome.progress.last(),
        Some(&1.0),
        "{:?}",
        outcome.progress
    );
    assert!(
        outcome.progress.iter().all(|p| (0.0..=1.0).contains(p)),
        "{:?}",
        outcome.progress
    );
    made
}

fn video(probed: &Value) -> Value {
    let found = streams(probed, "video");
    assert_eq!(found.len(), 1, "{probed}");
    found[0].clone()
}

fn sides(stream: &Value) -> (u64, u64) {
    (
        stream["width"].as_u64().expect("a width"),
        stream["height"].as_u64().expect("a height"),
    )
}

/// The clockwise turn of the first video stream, 0 to 359.
fn rotation(probed: &Value) -> f64 {
    let video = video(probed);
    let anticlockwise = video["side_data_list"]
        .as_array()
        .and_then(|list| list.iter().find_map(|d| d["rotation"].as_f64()))
        .unwrap_or(0.0);
    (-anticlockwise).rem_euclid(360.0)
}

/// The SHA-256 of each audio packet with its time, one line each.
fn audio_packets(file: &Path) -> String {
    run_ffprobe(&[
        "-v",
        "error",
        "-select_streams",
        "a:0",
        "-show_entries",
        "packet=pts,duration,data_hash",
        "-show_data_hash",
        "sha256",
        "-of",
        "csv=p=0",
        file.to_str().unwrap(),
    ])
}

/// The time of each displayed frame of the first real video stream, from
/// the first: the muxer moves a result's start to zero, so the times relative
/// to the first frame are what is kept, not the absolute start. A packet an
/// edit list hides is not a displayed frame.
fn frame_times(file: &Path) -> Vec<f64> {
    let times: Vec<f64> = run_ffprobe(&[
        "-v",
        "error",
        "-select_streams",
        "V:0",
        "-show_entries",
        "frame=best_effort_timestamp_time",
        "-of",
        "csv=p=0",
        file.to_str().unwrap(),
    ])
    .lines()
    .map(|line| line.trim().parse().expect("a time"))
    .collect();
    let first = times.first().copied().unwrap_or(0.0);
    times.iter().map(|t| t - first).collect()
}

#[tokio::test]
async fn video_keeps_what_it_had() {
    let _encodes = support::heavy().await;
    let clips = Clips::new();
    let base = clips.base();
    let outcome = make(&clips, &base, &settings(320, 320, Codec::H264)).await;
    let made = result_of(&outcome);
    assert_eq!((made.width, made.height), (320, 180));
    let probed = probe(&made.path);
    let stream = video(&probed);
    assert_eq!(sides(&stream), (320, 180));
    assert_eq!(stream["codec_name"], "h264");
    assert_eq!(stream["pix_fmt"], "yuv420p");
    let audio = streams(&probed, "audio");
    assert_eq!(audio.len(), 1, "{probed}");
    assert_eq!(audio[0]["codec_name"], "aac");
    let packets = audio_packets(&made.path);
    assert!(packets.lines().count() > 50, "{packets}");
    assert_eq!(packets, audio_packets(&base));
    // FFmpeg 9.1 writes the creation time twice with `use_metadata_tags`, in
    // the movie header and as a key, and ffprobe joins the two with `;`.
    let created = probed["format"]["tags"]["creation_time"]
        .as_str()
        .expect("a creation time");
    assert!(
        created
            .split(';')
            .all(|c| c == CREATED.replace('Z', ".000000Z")),
        "{created}"
    );
    let lasts = duration(&probed);
    assert!((lasts - duration(&probe(&base))).abs() < 0.1, "{lasts}");
    // The index first, so the file plays before it has fully arrived.
    let bytes = std::fs::read(&made.path).expect("the result");
    let find = |name: &[u8]| bytes.windows(4).position(|w| w == name);
    let (moov, mdat) = (find(b"moov").expect("moov"), find(b"mdat").expect("mdat"));
    assert!(moov < mdat, "moov at {moov}, mdat at {mdat}");

    let outcome = make(&clips, &base, &settings(1920, 1080, Codec::Hevc)).await;
    let stream = video(&probe(&result_of(&outcome).path));
    assert_eq!(stream["codec_name"], "hevc");
    assert_eq!(stream["codec_tag_string"], "hvc1");
    assert_eq!(sides(&stream), (640, 360));

    let outcome = make(&clips, &clips.silent(), &settings(1920, 1080, Codec::H264)).await;
    assert!(streams(&probe(&result_of(&outcome).path), "audio").is_empty());

    let outcome = make(
        &clips,
        &clips.full_range(),
        &settings(1920, 1080, Codec::H264),
    )
    .await;
    let stream = video(&probe(&result_of(&outcome).path));
    assert_eq!(stream["pix_fmt"], "yuvj420p");
    assert_eq!(stream["color_range"], "pc");
}

#[tokio::test]
async fn rotated_clip_keeps_its_tag() {
    let _encodes = support::heavy().await;
    let clips = Clips::new();
    let outcome = make(&clips, &clips.rotated(90), &settings(180, 320, Codec::H264)).await;
    let made = result_of(&outcome);
    assert_eq!((made.width, made.height), (180, 320));
    let probed = probe(&made.path);
    assert_eq!(sides(&video(&probed)), (320, 180));
    assert_eq!(rotation(&probed), 90.0);

    for degrees in [180, 270] {
        let outcome = make(
            &clips,
            &clips.rotated(degrees),
            &settings(1920, 1920, Codec::H264),
        )
        .await;
        let made = result_of(&outcome);
        let probed = probe(&made.path);
        assert_eq!(sides(&video(&probed)), (640, 360));
        assert_eq!(rotation(&probed), f64::from(degrees));
        let displayed = if degrees == 270 {
            (360, 640)
        } else {
            (640, 360)
        };
        assert_eq!((made.width, made.height), displayed);
    }
}

#[tokio::test]
async fn a_mirrored_clip_keeps_its_matrix() {
    let _encodes = support::heavy().await;
    let clips = Clips::new();
    let source = clips.mirrored(90);
    let matrix = display_matrix(&probe(&source)).expect("the source's matrix");
    // As it is, and through a scale.
    for (limits, stored) in [((1920, 1920), (640, 360)), ((180, 320), (320, 180))] {
        let outcome = make(&clips, &source, &settings(limits.0, limits.1, Codec::H264)).await;
        let made = result_of(&outcome);
        let probed = probe(&made.path);
        assert_eq!(sides(&video(&probed)), stored);
        let kept = display_matrix(&probed).expect("the result's matrix");
        assert!(is_mirror(&kept), "{kept}");
        assert_eq!(kept, matrix);
    }
}

#[tokio::test]
async fn a_stripped_video_keeps_only_its_rotation() {
    let _encodes = support::heavy().await;
    let clips = Clips::new();
    let stripped = VideoSettings {
        metadata: Metadata::Strip,
        ..settings(320, 320, Codec::H264)
    };
    let outcome = make(&clips, &clips.from_a_phone(90), &stripped).await;
    let made = result_of(&outcome);
    assert_eq!((made.width, made.height), (180, 320));
    let probed = probe(&made.path);
    let mut names: Vec<&str> = probed["format"]["tags"]
        .as_object()
        .expect("the format's tags")
        .keys()
        .map(String::as_str)
        .collect();
    names.sort_unstable();
    assert_eq!(
        names,
        [
            "compatible_brands",
            "encoder",
            "major_brand",
            "minor_version"
        ]
    );
    let stream = video(&probed);
    assert_eq!(stream["tags"]["language"], "und", "{stream}");
    assert_eq!(stream["tags"]["handler_name"], "VideoHandler", "{stream}");
    let audio = &streams(&probed, "audio")[0];
    assert_eq!(audio["tags"]["language"], "und", "{audio}");
    assert_eq!(audio["tags"]["handler_name"], "SoundHandler", "{audio}");
    let anticlockwise = stream["side_data_list"]
        .as_array()
        .and_then(|list| {
            list.iter()
                .find(|d| d["side_data_type"] == "Display Matrix")
        })
        .and_then(|d| d["rotation"].as_f64());
    assert_eq!(anticlockwise, Some(-90.0), "{stream}");
    assert!(display_matrix(&probed).is_some());
}

#[tokio::test]
async fn a_stripped_mirror_stays_a_mirror() {
    let _encodes = support::heavy().await;
    let clips = Clips::new();
    let stripped = VideoSettings {
        metadata: Metadata::Strip,
        ..settings(1920, 1920, Codec::H264)
    };
    let outcome = make(&clips, &clips.mirrored(90), &stripped).await;
    let probed = probe(&result_of(&outcome).path);
    let kept = display_matrix(&probed).expect("the result's matrix");
    assert!(is_mirror(&kept), "{kept}");
}

/// Every mean Y of `file` from `low` to `high`.
fn luma_between(file: &Path, low: f64, high: f64) {
    let means = luma_means(file);
    assert!(
        means.iter().all(|y| (low..=high).contains(y)),
        "{file:?}: {means:?}"
    );
}

/// A result of a tone map: 8 bits in BT.709, standard range, and no side
/// data of HDR or Dolby Vision on its stream or its first frame.
fn standard_range(file: &Path) {
    let probed = probe(file);
    let stream = video(&probed);
    assert_eq!(stream["pix_fmt"], "yuv420p", "{file:?}");
    assert_eq!(stream["color_range"], "tv", "{file:?}");
    for field in ["color_primaries", "color_transfer", "color_space"] {
        assert_eq!(stream[field], "bt709", "{file:?}: {field}");
    }
    let stream_types: Vec<&str> = stream["side_data_list"]
        .as_array()
        .map(|list| {
            list.iter()
                .filter_map(|d| d["side_data_type"].as_str())
                .collect()
        })
        .unwrap_or_default();
    for kind in [
        "Mastering display metadata",
        "Content light level metadata",
        "DOVI configuration record",
    ] {
        assert!(!stream_types.contains(&kind), "{file:?}: {stream_types:?}");
    }
    let frame_types = first_frame_side_data(file);
    assert!(
        !frame_types.iter().any(|t| t.starts_with("Mastering")
            || t.starts_with("Content light")
            || t.starts_with("Dolby Vision")),
        "{file:?}: {frame_types:?}"
    );
}

#[tokio::test]
async fn hdr_is_tone_mapped_to_standard_range() {
    let _encodes = support::heavy().await;
    let clips = Clips::new();
    let sources = [
        (clips.pq(), (320, 180)),
        (clips.hlg(), (320, 180)),
        (clips.rotated_hlg(90), (180, 320)),
    ];
    for (source, displayed) in &sources {
        for codec in [Codec::H264, Codec::Hevc] {
            for metadata in [Metadata::Keep, Metadata::Strip] {
                let asked = VideoSettings {
                    metadata,
                    ..settings(320, 320, codec)
                };
                let outcome = make(&clips, source, &asked).await;
                let made = result_of(&outcome);
                let case = format!("{source:?} {codec:?} {metadata:?}");
                assert_eq!((made.width, made.height), *displayed, "{case}");
                standard_range(&made.path);
                let probed = probe(&made.path);
                assert_eq!(sides(&video(&probed)), (320, 180), "{case}");
                if *displayed == (180, 320) {
                    assert_eq!(rotation(&probed), 90.0, "{case}");
                }
                luma_between(&made.path, 100.0, 130.0);
            }
        }
    }
}

#[tokio::test]
async fn reference_white_stays_bright() {
    let _encodes = support::heavy().await;
    let clips = Clips::new();
    for hdr in [Hdr::Pq, Hdr::Hlg] {
        let source = clips.reference_white(hdr);
        let outcome = make(&clips, &source, &settings(640, 640, Codec::H264)).await;
        let made = result_of(&outcome);
        standard_range(&made.path);
        luma_between(&made.path, 190.0, 214.0);
    }
}

#[tokio::test]
async fn ten_bits_become_eight() {
    let _encodes = support::heavy().await;
    let clips = Clips::new();
    let source = clips.ten_bit();
    let outcome = make(&clips, &source, &settings(1920, 1080, Codec::Hevc)).await;
    let made = result_of(&outcome);
    let stream = video(&probe(&made.path));
    assert_eq!(stream["pix_fmt"], "yuv420p");
    // The source's own tags, as it has them: no transfer, primaries or
    // matrix (ffprobe reads its range as `tv`).
    let before = video(&probe(&source));
    for field in [
        "color_range",
        "color_primaries",
        "color_transfer",
        "color_space",
    ] {
        assert_eq!(stream[field], before[field], "{field}");
    }
    assert_eq!(
        stream["color_transfer"].as_str().unwrap_or("unknown"),
        "unknown"
    );
    luma_between(&made.path, 122.0, 129.0);
}

#[tokio::test]
async fn an_hdr_file_without_zscale_fails_saying_so() {
    let _encodes = support::heavy().await;
    let clips = Clips::new();
    let source = clips.pq();
    let dir = tempfile::tempdir().unwrap();
    let tonemap = " .S tonemap           V->V       Conversion to/from different dynamic ranges.\n";
    let zscale =
        " .S zscale            V->V       Apply resizing, colorspace and bit depth conversion.\n";
    for (name, listing, missing) in [
        ("only-tonemap", tonemap, "zscale"),
        ("only-zscale", zscale, "tonemap"),
    ] {
        let tools = Tools {
            ffmpeg: support::stand_in(dir.path(), name, listing),
            ..clips::tools()
        };
        let outcome = make_using(&tools, &clips, &source, &settings(320, 320, Codec::H264)).await;
        match &outcome.result {
            Err(JobError::Encoder(detail)) => assert_eq!(
                detail,
                &format!("FFmpeg has no {missing} filter, which HDR video needs")
            ),
            other => panic!("{other:?}"),
        }
        assert!(files_in(&outcome.work).is_empty(), "{name}");
    }
}

#[tokio::test]
async fn a_result_that_keeps_hdr_is_refused() {
    let _encodes = support::heavy().await;
    let clips = Clips::new();
    let tools = clips::tools();
    let cancel = CancellationToken::new();
    let pq = clips.pq();
    let facts = engine::video::probe(&tools, &pq, &cancel, None)
        .await
        .unwrap();
    let refused = check_result(
        &tools,
        &pq,
        &facts,
        &settings(1920, 1080, Codec::Hevc),
        (640, 360),
        &cancel,
        None,
    )
    .await;
    assert_eq!(
        encoder_detail(refused),
        "the result is not what the recipe asks: yuv420p10le, not 8 bits"
    );
    let refused = check_result(
        &tools,
        &clips.keeps_mastering(),
        &facts,
        &settings(1920, 1080, Codec::H264),
        (640, 360),
        &cancel,
        None,
    )
    .await;
    assert_eq!(
        encoder_detail(refused),
        "the result is not what the recipe asks: it carries Mastering display metadata"
    );
}

#[tokio::test]
async fn frame_times_survive() {
    let _encodes = support::heavy().await;
    let clips = Clips::new();
    // 30 then 15 frames a second; and a stream copy cut from the middle, whose
    // edit list hides its first 15 packets.
    for (source, frames) in [(clips.uneven_frames(), 45), (clips.trimmed(), 75)] {
        let outcome = make(&clips, &source, &settings(1920, 1080, Codec::H264)).await;
        let (before, after) = (frame_times(&source), frame_times(&result_of(&outcome).path));
        assert_eq!(before.len(), frames, "{source:?}: {before:?}");
        assert_eq!(after.len(), frames, "{source:?}: {after:?}");
        for (b, a) in before.iter().zip(&after) {
            assert!((b - a).abs() < 0.001, "{source:?}:\n{before:?}\n{after:?}");
        }
    }
}

#[tokio::test]
async fn a_cover_picture_first_is_not_the_video() {
    let _encodes = support::heavy().await;
    let clips = Clips::new();
    let source = clips.cover_first();
    let outcome = make(&clips, &source, &settings(320, 320, Codec::H264)).await;
    let made = result_of(&outcome);
    let probed = probe(&made.path);
    let stream = video(&probed);
    assert_eq!(stream["codec_name"], "h264");
    assert_eq!(sides(&stream), (320, 180));
    assert_eq!(stream["disposition"]["attached_pic"], 0);
    assert_eq!(frame_times(&made.path).len(), 60);
    assert_eq!(streams(&probed, "audio").len(), 1, "{probed}");
}

#[tokio::test]
async fn data_streams_are_dropped() {
    let _encodes = support::heavy().await;
    let clips = Clips::new();
    let outcome = make(
        &clips,
        &clips.with_timecode(),
        &settings(1920, 1080, Codec::H264),
    )
    .await;
    let probed = probe(&result_of(&outcome).path);
    let kinds: Vec<&str> = probed["streams"]
        .as_array()
        .expect("streams")
        .iter()
        .map(|s| s["codec_type"].as_str().expect("a type"))
        .collect();
    // `with_timecode` has no audio: the one video stream is all.
    assert_eq!(kinds, ["video"]);
    assert_eq!(probed["format"]["tags"]["com.apple.quicktime.make"], MAKE);

    let outcome = make(&clips, &clips.base(), &settings(1920, 1080, Codec::H264)).await;
    let probed = probe(&result_of(&outcome).path);
    let kinds: Vec<&str> = probed["streams"]
        .as_array()
        .expect("streams")
        .iter()
        .map(|s| s["codec_type"].as_str().expect("a type"))
        .collect();
    assert_eq!(kinds, ["video", "audio"]);
}

/// The detail of an `Encoder` error; anything else fails the test.
fn encoder_detail(result: Result<(), JobError>) -> String {
    match result {
        Err(JobError::Encoder(detail)) => detail,
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn short_result_is_an_encoder_error() {
    let _encodes = support::heavy().await;
    let clips = Clips::new();
    let tools = clips::tools();
    let cancel = CancellationToken::new();
    let base = clips.base();
    let source = engine::video::probe(&tools, &base, &cancel, None)
        .await
        .expect("the facts");
    let large = settings(1920, 1080, Codec::H264);
    let check =
        async |file: &Path, facts: &VideoFacts, settings: &VideoSettings, target: (u32, u32)| {
            check_result(&tools, file, facts, settings, target, &cancel, None).await
        };
    // The source itself is the whole video.
    check(&base, &source, &large, (640, 360))
        .await
        .expect("the whole video");

    let short = clips.first_seconds(&base, 1);
    let detail = encoder_detail(check(&short, &source, &large, (640, 360)).await);
    assert!(
        detail.starts_with("the result is not the whole video: ")
            && detail.contains("1.0")
            && detail.contains("2.0"),
        "{detail}"
    );

    let silent = clips.silent();
    let silent_facts = engine::video::probe(&tools, &silent, &cancel, None)
        .await
        .expect("the facts");
    let other_size = clips.sized(320, 180);
    let detail = encoder_detail(check(&other_size, &silent_facts, &large, (640, 360)).await);
    assert!(
        detail.starts_with("the result is not the whole video: ")
            && detail.contains("320 by 180")
            && detail.contains("640 by 360"),
        "{detail}"
    );

    let detail = encoder_detail(check(&clips.audio_only(), &source, &large, (640, 360)).await);
    assert_eq!(detail, "the result is not the whole video: no video stream");

    let detail = encoder_detail(check(&silent, &source, &large, (640, 360)).await);
    assert_eq!(detail, "the result is not the whole video: no audio stream");

    let detail = encoder_detail(
        check(
            &base,
            &source,
            &settings(1920, 1080, Codec::Hevc),
            (640, 360),
        )
        .await,
    );
    assert_eq!(
        detail,
        "the result is not what the recipe asks: h264, not hevc"
    );

    let detail =
        encoder_detail(check(&base, &source, &settings(320, 320, Codec::H264), (640, 360)).await);
    assert_eq!(
        detail,
        "the result is not what the recipe asks: 640 by 360 as displayed, outside 320 by 320"
    );

    let detail = encoder_detail(check(&base, &facts(320, 180, 0), &large, (640, 360)).await);
    assert_eq!(
        detail,
        "the result is not what the recipe asks: 640 by 360 as displayed, larger than the source's 320 by 180"
    );

    let detail = encoder_detail(check(&base, &facts(640, 360, 90), &large, (640, 360)).await);
    assert_eq!(
        detail,
        "the result is not the whole video: turned 0 degrees, not 90"
    );

    let detail =
        encoder_detail(check(&clips.with_timecode(), &silent_facts, &large, (640, 360)).await);
    assert_eq!(
        detail,
        "the result is not the whole video: a MOV, not an MP4"
    );
    let detail = encoder_detail(check(&clips.mkv(), &source, &large, (640, 360)).await);
    assert_eq!(
        detail,
        "the result is not the whole video: not an MP4 (matroska,webm)"
    );

    let unreadable = clips.file("nothing.mp4", b"not a video");
    let detail = encoder_detail(check(&unreadable, &source, &large, (640, 360)).await);
    assert_eq!(
        detail,
        "the result is not the whole video: it cannot be read"
    );
}

#[tokio::test]
async fn a_cut_source_leaves_nothing() {
    let _encodes = support::heavy().await;
    // The index says two seconds; the encode ends with exit 0 after about
    // one, where the data ends.
    let clips = Clips::new();
    let outcome = make(&clips, &clips.cut_off(), &settings(1920, 1080, Codec::H264)).await;
    match &outcome.result {
        Err(JobError::Encoder(detail)) => assert!(
            detail.starts_with("the result is not the whole video: "),
            "{detail}"
        ),
        other => panic!("{other:?}"),
    }
    assert!(
        files_in(&outcome.work).is_empty(),
        "{:?}",
        files_in(&outcome.work)
    );
}

#[tokio::test]
async fn a_failing_tool_names_its_first_line() {
    let _encodes = support::heavy().await;
    // ffprobe in the place of ffmpeg reads the source, then refuses the
    // encode's arguments.
    let clips = Clips::new();
    let tools = clips::tools();
    let tools = engine::tools::Tools {
        ffmpeg: tools.ffprobe.clone(),
        ..tools
    };
    let work = clips.dir().join("work");
    std::fs::create_dir(&work).expect("the work directory");
    let result = make_video(
        &tools,
        &clips.base(),
        &settings(1920, 1080, Codec::H264),
        None,
        &work,
        &|_| {},
        &CancellationToken::new(),
        &JobLimits::NONE,
        &|_| {},
    )
    .await;
    match result {
        Err(JobError::Encoder(detail)) => assert!(
            detail.contains("nostdin") && !detail.contains('\n') && detail.chars().count() <= 200,
            "{detail}"
        ),
        other => panic!("{other:?}"),
    }
    assert!(
        files_in(&work).is_empty(),
        "left behind: {:?}",
        files_in(&work)
    );
}

#[tokio::test]
async fn a_failed_encode_says_why() {
    let _encodes = support::heavy().await;
    // HEVC inside 2 by 2: x265 refuses a picture that small. FFmpeg's last
    // line is always "Conversion failed!"; its first error line is the cause.
    let clips = Clips::new();
    let outcome = make(&clips, &clips.base(), &settings(2, 2, Codec::Hevc)).await;
    match &outcome.result {
        Err(JobError::Encoder(detail)) => {
            assert!(detail.contains("Image size is too small"), "{detail}");
            assert!(!detail.contains("Conversion failed"), "{detail}");
            assert!(
                !detail.contains('\n') && detail.chars().count() <= 200,
                "{detail}"
            );
        }
        other => panic!("{other:?}"),
    }
    assert!(
        files_in(&outcome.work).is_empty(),
        "{:?}",
        files_in(&outcome.work)
    );
}

#[tokio::test]
async fn cancel_kills_the_encode() {
    let _encodes = support::alone().await;
    let clips = Clips::new();
    let source = clips.sized(1920, 1080);
    let work = clips.dir().join("work");
    std::fs::create_dir(&work).expect("the work directory");
    let cancel = CancellationToken::new();
    // Fired at the encode's first progress above zero, so that the encode
    // itself is what is killed, not the probe before it.
    let fired: Mutex<Option<(Instant, f32)>> = Mutex::new(None);
    let on_progress = |share: f32| {
        let mut fired = fired.lock().unwrap();
        if share > 0.0 && fired.is_none() {
            *fired = Some((Instant::now(), share));
            cancel.cancel();
        }
    };
    let result = make_video(
        &clips::tools(),
        &source,
        &settings(1920, 1080, Codec::Hevc),
        None,
        &work,
        &on_progress,
        &cancel,
        &JobLimits::NONE,
        &|_| {},
    )
    .await;
    let ended = Instant::now();
    assert!(matches!(result, Err(JobError::Cancelled)), "{result:?}");
    let (fired, share) = fired.lock().unwrap().expect("the cancel fired");
    assert!(share < 1.0, "fired only at the end: {share}");
    assert!(
        ended - fired < Duration::from_secs(1),
        "{:?}",
        ended - fired
    );
    assert!(
        files_in(&work).is_empty(),
        "left behind: {:?}",
        files_in(&work)
    );
    // No tool of this test is left: each child it ran names its source.
    let left = support::children(&[source.to_str().unwrap()]);
    assert!(left.is_empty(), "still running: {left:?}");
}
