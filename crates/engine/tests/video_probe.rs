#[path = "support/clips.rs"]
mod clips;

use std::path::Path;

use clips::Clips;
use engine::api::{Codec, Metadata, VideoSettings};
use engine::error::JobError;
use engine::video::{Hdr, VideoFacts, probe, read_probe};
use tokio_util::sync::CancellationToken;

const UNREADABLE: &str = "not a video the app can read";

/// What ffprobe answers for a plain clip: H.264 in an MP4 with one AAC stream.
const PLAIN: &str = r#"{
    "streams": [
        {
            "index": 0,
            "codec_name": "h264",
            "profile": "High",
            "codec_type": "video",
            "codec_tag_string": "avc1",
            "width": 640,
            "height": 360,
            "pix_fmt": "yuv420p",
            "color_range": "tv",
            "color_space": "bt709",
            "color_transfer": "bt709",
            "color_primaries": "bt709",
            "r_frame_rate": "30/1",
            "duration": "2.000000",
            "disposition": { "default": 1, "attached_pic": 0, "timed_thumbnails": 0 },
            "tags": { "language": "und", "handler_name": "VideoHandler" }
        },
        {
            "index": 1,
            "codec_name": "aac",
            "codec_type": "audio",
            "sample_rate": "48000",
            "channels": 1,
            "duration": "2.000000",
            "disposition": { "default": 1, "attached_pic": 0, "timed_thumbnails": 0 }
        }
    ],
    "format": {
        "filename": "clip.mp4",
        "nb_streams": 2,
        "format_name": "mov,mp4,m4a,3gp,3g2,mj2",
        "duration": "2.000000",
        "probe_score": 100
    }
}"#;

fn fixture(name: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name);
    std::fs::read_to_string(path).expect("the fixture")
}

/// `PLAIN` with `change` made to its JSON.
fn plain_with(change: impl FnOnce(&mut serde_json::Value)) -> String {
    let mut value: serde_json::Value = serde_json::from_str(PLAIN).unwrap();
    change(&mut value);
    value.to_string()
}

fn refusal(result: Result<VideoFacts, JobError>) -> String {
    match result {
        Err(JobError::Unsupported(detail)) => detail,
        other => panic!("not a refusal: {other:?}"),
    }
}

#[test]
fn read_probe_table() {
    assert_eq!(
        read_probe(PLAIN).unwrap(),
        VideoFacts {
            width: 640,
            height: 360,
            rotation: 0,
            codec: Codec::H264,
            pixel_format: "yuv420p".to_owned(),
            range: Some("tv".to_owned()),
            primaries: Some("bt709".to_owned()),
            transfer: Some("bt709".to_owned()),
            matrix: Some("bt709".to_owned()),
            hdr: None,
            dolby_vision: None,
            has_audio: true,
            duration: 2.0,
            video_duration: Some(2.0),
        }
    );

    // A MOV of a phone: HEVC, AAC, two metadata streams, turned a quarter.
    let phone = read_probe(&fixture("iphone.json")).unwrap();
    assert_eq!((phone.width, phone.height), (1920, 1080));
    assert_eq!(phone.rotation, 90);
    assert_eq!(phone.codec, Codec::Hevc);
    assert!(phone.has_audio);

    // Dolby Vision: profiles 7 and 8 are read as the HDR stream under them,
    // another profile is refused by its number, a record without one as
    // before.
    let phone = read_probe(&fixture("dolby-vision-8.json")).unwrap();
    assert_eq!(phone.hdr, Some(Hdr::Hlg));
    assert_eq!(phone.dolby_vision, Some(8));
    assert_eq!(phone.pixel_format, "yuv420p10le");
    let disc = read_probe(&fixture("dolby-vision-7.json")).unwrap();
    assert_eq!(disc.hdr, Some(Hdr::Pq));
    assert_eq!(disc.dolby_vision, Some(7));
    assert_eq!(
        refusal(read_probe(&fixture("dolby-vision-5.json"))),
        "Dolby Vision profile 5 video"
    );
    // Taken only when the picture under it is PQ or HLG: a profile 8 over a
    // BT.709 picture (8.2), or over one with no transfer, is refused.
    assert_eq!(
        refusal(read_probe(&fixture("dolby-vision-8-sdr.json"))),
        "Dolby Vision profile 8 video, its picture not PQ or HLG (bt709)"
    );
    let mut untagged: serde_json::Value =
        serde_json::from_str(&fixture("dolby-vision-8.json")).unwrap();
    untagged["streams"][0]
        .as_object_mut()
        .unwrap()
        .remove("color_transfer");
    assert_eq!(
        refusal(read_probe(&untagged.to_string())),
        "Dolby Vision profile 8 video, its picture not PQ or HLG (unknown)"
    );
    assert_eq!(
        refusal(read_probe(&fixture("dolby-vision.json"))),
        "Dolby Vision video"
    );
    for text in ["", "not JSON", "[]", "{\"streams\": 3}", "{}"] {
        assert_eq!(refusal(read_probe(text)), UNREADABLE, "{text:?}");
    }

    // A cover picture is not a second video.
    let covered = plain_with(|v| {
        let cover = serde_json::json!({
            "index": 2, "codec_name": "mjpeg", "codec_type": "video",
            "width": 300, "height": 300, "pix_fmt": "yuvj420p",
            "disposition": { "default": 0, "attached_pic": 1 }
        });
        v["streams"].as_array_mut().unwrap().push(cover);
    });
    assert_eq!(read_probe(&covered).unwrap().width, 640);

    let second_video = plain_with(|v| {
        let copy = v["streams"][0].clone();
        v["streams"].as_array_mut().unwrap().push(copy);
    });
    assert_eq!(refusal(read_probe(&second_video)), "2 video streams");

    // An older file holds only the tag `rotate`, turned clockwise.
    let tagged = plain_with(|v| v["streams"][0]["tags"]["rotate"] = "270".into());
    assert_eq!(read_probe(&tagged).unwrap().rotation, 270);
    // A display matrix is turned anticlockwise; a hundredth of a degree off
    // a quarter is float noise.
    let turned = |matrix: f64| {
        plain_with(|v| {
            v["streams"][0]["side_data_list"] = serde_json::json!([
                { "side_data_type": "Display Matrix", "rotation": matrix }
            ]);
        })
    };
    for (matrix, rotation) in [
        (-90.0, 90),
        (-90.004, 90),
        (90.0, 270),
        (180.0, 180),
        (-180.0, 180),
        (-270.0, 270),
    ] {
        assert_eq!(
            read_probe(&turned(matrix)).unwrap().rotation,
            rotation,
            "{matrix}"
        );
    }
    // A turn that is not a quarter is refused, named clockwise.
    assert_eq!(refusal(read_probe(&turned(-45.0))), "rotation 45 degrees");
    assert_eq!(refusal(read_probe(&turned(-91.5))), "rotation 92 degrees");
    assert_eq!(refusal(read_probe(&turned(45.0))), "rotation 315 degrees");
    let tilted = plain_with(|v| v["streams"][0]["tags"]["rotate"] = "45".into());
    assert_eq!(refusal(read_probe(&tilted)), "rotation 45 degrees");
    // In the table's order: after the codec, before Dolby Vision.
    let vp9_tilted = plain_with(|v| {
        v["streams"][0]["codec_name"] = "vp9".into();
        v["streams"][0]["tags"]["rotate"] = "45".into();
    });
    assert_eq!(refusal(read_probe(&vp9_tilted)), "video codec vp9");
    let mut dolby: serde_json::Value = serde_json::from_str(&fixture("dolby-vision.json")).unwrap();
    dolby["streams"][0]["tags"]["rotate"] = "45".into();
    assert_eq!(
        refusal(read_probe(&dolby.to_string())),
        "rotation 45 degrees"
    );

    // Colour values that are unknown are none.
    let unknown = plain_with(|v| {
        v["streams"][0]["color_transfer"] = "unknown".into();
        v["streams"][0]["color_space"] = serde_json::Value::Null;
        v["streams"][0]
            .as_object_mut()
            .unwrap()
            .remove("color_range");
    });
    let facts = read_probe(&unknown).unwrap();
    assert_eq!(
        (facts.transfer, facts.matrix, facts.range),
        (None, None, None)
    );

    // Numbers out of bounds, or not numbers, are not a video.
    let broken: [fn(&mut serde_json::Value); 11] = [
        |v| v["streams"][0]["width"] = 0.into(),
        // A side under 2 cannot be encoded at an even size without enlarging.
        |v| v["streams"][0]["width"] = 1.into(),
        |v| v["streams"][0]["height"] = 1.into(),
        |v| v["streams"][0]["height"] = 65536.into(),
        |v| v["streams"][0]["width"] = "640".into(),
        |v| v["streams"][0]["width"] = (-640).into(),
        |v| v["format"]["duration"] = "-1.0".into(),
        |v| v["format"]["duration"] = "0.000000".into(),
        |v| v["format"]["duration"] = "inf".into(),
        |v| v["format"]["duration"] = "NaN".into(),
        |v| {
            v["format"].as_object_mut().unwrap().remove("duration");
        },
    ];
    for change in broken {
        let text = plain_with(change);
        assert_eq!(refusal(read_probe(&text)), UNREADABLE, "{text}");
    }

    // The container is named before the sides and the duration are read: a
    // stream written live has no duration.
    let live = plain_with(|v| {
        v["format"]["format_name"] = "matroska,webm".into();
        v["format"].as_object_mut().unwrap().remove("duration");
        v["streams"][0]["width"] = 0.into();
    });
    assert_eq!(
        refusal(read_probe(&live)),
        "not an MP4 or MOV file (matroska,webm)"
    );

    // What the file names reaches the detail plain and short.
    let odd = plain_with(|v| {
        v["format"]["format_name"] = format!("avi\n<b>{}", "x".repeat(100)).into();
    });
    assert_eq!(
        refusal(read_probe(&odd)),
        format!("not an MP4 or MOV file (avib{})", "x".repeat(36))
    );
    let codec = plain_with(|v| v["streams"][0]["codec_name"] = "vp9 / C:\\x".into());
    assert_eq!(refusal(read_probe(&codec)), "video codec vp9Cx");
    let pixels = plain_with(|v| v["streams"][0]["pix_fmt"] = "yuv422p".into());
    assert_eq!(refusal(read_probe(&pixels)), "pixel format yuv422p");
    let twelve = plain_with(|v| v["streams"][0]["pix_fmt"] = "yuv420p12le".into());
    assert_eq!(refusal(read_probe(&twelve)), "12-bit video");
    let semi = plain_with(|v| v["streams"][0]["pix_fmt"] = "p010le".into());
    assert_eq!(refusal(read_probe(&semi)), "pixel format p010le");
    let wide = plain_with(|v| v["streams"][0]["pix_fmt"] = "yuv422p10le".into());
    assert_eq!(refusal(read_probe(&wide)), "pixel format yuv422p10le");
    // The transfer alone makes it HDR, in 8 bits too.
    let eight_bit_pq = plain_with(|v| v["streams"][0]["color_transfer"] = "smpte2084".into());
    let facts = read_probe(&eight_bit_pq).unwrap();
    assert_eq!(facts.hdr, Some(Hdr::Pq));
    assert_eq!(facts.pixel_format, "yuv420p");

    // Pixels that are not square: the limits are measured on stored pixels.
    // Absent, 1:1 and 0:1 (unknown) are square.
    let sar = |ratio: &str| plain_with(|v| v["streams"][0]["sample_aspect_ratio"] = ratio.into());
    for square in ["1:1", "0:1", "3:3"] {
        assert_eq!(read_probe(&sar(square)).unwrap().width, 640, "{square}");
    }
    assert_eq!(
        refusal(read_probe(&sar("4:3"))),
        "pixels that are not square (4:3)"
    );
    assert_eq!(
        refusal(read_probe(&sar("4:3\n<b>/C:\\x"))),
        "pixels that are not square (43bCx)"
    );
    assert_eq!(
        refusal(read_probe(&sar(&format!("{}:1", "9".repeat(60))))),
        format!("pixels that are not square ({})", "9".repeat(40))
    );
    // After the pixel format, before the audio.
    let both = plain_with(|v| {
        v["streams"][0]["pix_fmt"] = "yuv422p".into();
        v["streams"][0]["sample_aspect_ratio"] = "4:3".into();
    });
    assert_eq!(refusal(read_probe(&both)), "pixel format yuv422p");
    let with_opus = plain_with(|v| {
        v["streams"][0]["sample_aspect_ratio"] = "4:3".into();
        v["streams"][1]["codec_name"] = "opus".into();
    });
    assert_eq!(
        refusal(read_probe(&with_opus)),
        "pixels that are not square (4:3)"
    );

    // Interlaced video: each field order of two fields is refused;
    // progressive, unknown and an absent value are taken.
    let fields = |order: &str| plain_with(|v| v["streams"][0]["field_order"] = order.into());
    for order in ["tt", "bb", "tb", "bt"] {
        assert_eq!(
            refusal(read_probe(&fields(order))),
            "interlaced video",
            "{order}"
        );
    }
    for order in ["progressive", "unknown"] {
        assert_eq!(read_probe(&fields(order)).unwrap().width, 640, "{order}");
    }
    assert_eq!(read_probe(PLAIN).unwrap().width, 640);
    // After the pixels that are not square, before the audio.
    let interlaced_and_wide = plain_with(|v| {
        v["streams"][0]["field_order"] = "tt".into();
        v["streams"][0]["sample_aspect_ratio"] = "4:3".into();
    });
    assert_eq!(
        refusal(read_probe(&interlaced_and_wide)),
        "pixels that are not square (4:3)"
    );
    let interlaced_with_opus = plain_with(|v| {
        v["streams"][0]["field_order"] = "bb".into();
        v["streams"][1]["codec_name"] = "opus".into();
    });
    assert_eq!(
        refusal(read_probe(&interlaced_with_opus)),
        "interlaced video"
    );
}

#[test]
fn video_settings_read_the_servers_shape() {
    let settings: VideoSettings = serde_json::from_value(serde_json::json!({
        "maxWidth": 1920, "maxHeight": 1080, "codec": "HEVC", "quality": 60
    }))
    .unwrap();
    assert_eq!(
        settings,
        VideoSettings {
            max_width: 1920,
            max_height: 1080,
            codec: Codec::Hevc,
            quality: 60,
            metadata: Metadata::Keep,
        }
    );
    let h264: VideoSettings = serde_json::from_value(serde_json::json!({
        "maxWidth": 640, "maxHeight": 360, "codec": "H264", "quality": 1
    }))
    .unwrap();
    assert_eq!(h264.codec, Codec::H264);
    let unknown = serde_json::json!({
        "maxWidth": 640, "maxHeight": 360, "codec": "AV1", "quality": 1
    });
    assert!(serde_json::from_value::<VideoSettings>(unknown).is_err());
}

async fn probed(file: &Path) -> Result<VideoFacts, JobError> {
    probe(&clips::tools(), file, &CancellationToken::new(), None).await
}

#[tokio::test]
async fn refusals_name_what_was_found() {
    let clips = Clips::new();
    let refused = [
        (clips.mkv(), "not an MP4 or MOV file (matroska,webm)"),
        (clips.opus_audio(), "audio codec opus"),
        (clips.two_audio(), "2 audio streams"),
        (
            clips.live_matroska(),
            "not an MP4 or MOV file (matroska,webm)",
        ),
        (clips.rotated(45), "rotation 45 degrees"),
        (clips.jpeg(), "not an MP4 or MOV file (jpeg_pipe)"),
        (clips.non_square(), "pixels that are not square (4:3)"),
        (clips.interlaced(), "interlaced video"),
        (clips.file("empty.mp4", b""), UNREADABLE),
    ];
    for (file, detail) in refused {
        assert_eq!(refusal(probed(&file).await), detail, "{file:?}");
    }

    let accepted = [
        (clips.base(), Codec::H264, true, 0, "yuv420p"),
        (clips.hevc(), Codec::Hevc, true, 0, "yuv420p"),
        (clips.silent(), Codec::H264, false, 0, "yuv420p"),
        (clips.full_range(), Codec::H264, false, 0, "yuvj420p"),
        (clips.rotated(90), Codec::H264, true, 90, "yuv420p"),
        (clips.with_timecode(), Codec::H264, false, 0, "yuv420p"),
        (clips.uneven_frames(), Codec::H264, false, 0, "yuv420p"),
    ];
    for (file, codec, has_audio, rotation, pixel_format) in accepted {
        let facts = probed(&file)
            .await
            .unwrap_or_else(|e| panic!("{file:?}: {e:?}"));
        assert_eq!(facts.codec, codec, "{file:?}");
        assert_eq!(facts.has_audio, has_audio, "{file:?}");
        assert_eq!(facts.rotation, rotation, "{file:?}");
        assert_eq!(facts.pixel_format, pixel_format, "{file:?}");
        assert_eq!((facts.width, facts.height), (640, 360), "{file:?}");
        assert!(
            (facts.duration - 2.0).abs() < 0.1,
            "{file:?}: {}",
            facts.duration
        );
    }
    let full = probed(&clips.full_range()).await.unwrap();
    assert_eq!(full.range.as_deref(), Some("pc"));
    let small = probed(&clips.sized(320, 180)).await.unwrap();
    assert_eq!((small.width, small.height), (320, 180));
    for degrees in [180, 270] {
        let turned = probed(&clips.rotated(degrees)).await.unwrap();
        assert_eq!(turned.rotation, degrees);
    }
}

#[tokio::test]
async fn hdr_and_ten_bit_clips_are_taken() {
    let clips = Clips::new();
    for (file, hdr) in [
        (clips.pq(), Some(Hdr::Pq)),
        (clips.hlg(), Some(Hdr::Hlg)),
        (clips.ten_bit(), None),
    ] {
        let facts = probed(&file)
            .await
            .unwrap_or_else(|e| panic!("{file:?}: {e:?}"));
        assert_eq!(facts.hdr, hdr, "{file:?}");
        assert_eq!(facts.pixel_format, "yuv420p10le", "{file:?}");
        assert_eq!(facts.dolby_vision, None, "{file:?}");
    }
}
