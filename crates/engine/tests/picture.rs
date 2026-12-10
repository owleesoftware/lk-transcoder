mod support;

use std::path::{Path, PathBuf};

use engine::api::{Frame, ImageFormat, ImageSettings, Metadata, PictureSettings, SourceKind};
use engine::error::JobError;
use engine::picture::{NOT_HEIC, RAW_EXTENSIONS, decode_heic, is_hevc_heif, source_of};
use engine::settings::JobLimits;
use serde_json::json;
use support::Pictures;
use tokio_util::sync::CancellationToken;

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

fn files_in(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .expect("the work directory")
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[test]
fn the_three_system_recipes_read_as_picture_settings() {
    let thumb: PictureSettings = serde_json::from_value(json!({"maxWidth":512,"maxHeight":512,"maxBytes":80000,"format":"WEBP","metadata":"STRIP","sources":["IMAGE","RAW","VIDEO"],"frame":"MIDDLE"})).unwrap();
    assert_eq!(
        thumb.image,
        ImageSettings {
            max_width: 512,
            max_height: 512,
            max_bytes: 80_000,
            format: ImageFormat::Webp,
            metadata: Metadata::Strip
        }
    );
    assert_eq!(
        thumb.sources,
        [SourceKind::Image, SourceKind::Raw, SourceKind::Video]
    );
    assert_eq!((thumb.frame, thumb.frame_count()), (Some(Frame::Middle), 1));
    let preview: PictureSettings = serde_json::from_value(json!({"maxWidth":2048,"maxHeight":2048,"maxBytes":600000,"format":"WEBP","metadata":"STRIP","sources":["IMAGE","RAW","VIDEO"],"frame":"MIDDLE"})).unwrap();
    assert_eq!(
        (preview.image.max_width, preview.image.max_bytes),
        (2048, 600_000)
    );
    let scrub: PictureSettings = serde_json::from_value(json!({"maxWidth":512,"maxHeight":512,"maxBytes":800000,"format":"WEBP","metadata":"STRIP","sources":["VIDEO"],"frames":20})).unwrap();
    assert_eq!((scrub.frame, scrub.frame_count()), (None, 20));
    assert!(
        scrub.applies_to(SourceKind::Video)
            && !scrub.applies_to(SourceKind::Image)
            && !scrub.applies_to(SourceKind::Raw)
    );
}

#[test]
fn settings_a_picture_job_cannot_read() {
    for bad in [
        json!({"frames":0}),
        json!({"sources":["HEIC"]}),
        json!({"frame":"FIRST"}),
        json!({"sources":"VIDEO"}),
    ] {
        let mut settings = json!({"maxWidth":512,"maxHeight":512,"maxBytes":800000,"format":"WEBP","sources":["VIDEO"]});
        settings
            .as_object_mut()
            .unwrap()
            .extend(bad.as_object().unwrap().clone());
        assert!(
            serde_json::from_value::<PictureSettings>(settings.clone()).is_err(),
            "{settings}"
        );
    }
}

#[test]
fn an_original_is_raw_by_its_name_then_video_or_image_by_its_type() {
    assert_eq!(RAW_EXTENSIONS.len(), 22);
    for ext in RAW_EXTENSIONS {
        assert_eq!(
            source_of(&format!("x.{ext}"), "video/mp4"),
            Some(SourceKind::Raw)
        );
        assert_eq!(
            source_of(
                &format!("X.{}", ext.to_uppercase()),
                "application/octet-stream"
            ),
            Some(SourceKind::Raw)
        );
    }
    assert_eq!(source_of("a.jpg", "image/jpeg"), Some(SourceKind::Image));
    assert_eq!(
        source_of("IMG_1.HEIC", "image/heic"),
        Some(SourceKind::Image)
    );
    assert_eq!(
        source_of("clip.mov", "video/quicktime"),
        Some(SourceKind::Video)
    );
    assert_eq!(source_of("raf", "image/jpeg"), Some(SourceKind::Image));
    assert_eq!(source_of("a.braw", "application/octet-stream"), None);
    assert_eq!(source_of("a.r3d", "application/octet-stream"), None);
    assert_eq!(source_of("a.pdf", "application/pdf"), None);
}

#[test]
fn a_name_whose_only_dot_is_its_first_character_has_no_extension() {
    assert_eq!(source_of(".nef", "image/jpeg"), Some(SourceKind::Image));
    assert_eq!(source_of(".nef", "application/octet-stream"), None);
    assert_eq!(
        source_of(".x.nef", "application/octet-stream"),
        Some(SourceKind::Raw)
    );
}

#[test]
fn a_heic_is_told_by_its_brands() {
    let kept = std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/hevc.heic"
    ))
    .unwrap();
    assert!(is_hevc_heif(&kept[..64]));
    assert!(is_hevc_heif(b"\0\0\0\x18ftypmif1\0\0\0\0mif1heic"));
    assert!(!is_hevc_heif(b"\0\0\0\x1cftypavif\0\0\0\0avifmif1miaf"));
    assert!(!is_hevc_heif(b"\xff\xd8\xff\xe0\0\x10JFIF"));
    assert!(!is_hevc_heif(b"\0\0"));
}

#[tokio::test]
async fn a_tiled_turned_and_mirrored_heic_is_decoded_whole_and_upright() {
    let _encodes = support::heavy().await;
    let pics = Pictures::new();
    let work = pics.subdir("work");
    let png = decode_heic(
        &support::tools(),
        &fixture("tiled.heic"),
        &work,
        &CancellationToken::new(),
        &JobLimits::NONE,
    )
    .await
    .unwrap();
    assert_eq!(png, work.join("heic.png"));
    let fields = support::header(&png);
    assert_eq!(fields["vips-loader"], "pngload");
    assert_eq!(
        (fields["width"].as_str(), fields["height"].as_str()),
        ("240", "320")
    );
    let red = support::pixel(&png, 5, 5);
    assert!(red[0] > 200.0 && red[1] < 60.0, "{red:?}");
    let green = support::pixel(&png, 5, 315);
    assert!(green[1] > 200.0 && green[0] < 60.0, "{green:?}");
    let grey = support::pixel(&png, 235, 5);
    assert!((grey[0] - grey[1]).abs() < 20.0, "{grey:?}");
}

#[tokio::test]
async fn a_single_tile_heic_is_decoded_and_anything_else_is_refused() {
    let _encodes = support::heavy().await;
    let pics = Pictures::new();
    let work = pics.subdir("work");
    let tools = support::tools();
    let decode = |file: PathBuf, cancel: CancellationToken| {
        let (tools, work) = (tools.clone(), work.clone());
        async move { decode_heic(&tools, &file, &work, &cancel, &JobLimits::NONE).await }
    };

    let png = decode(fixture("hevc.heic"), CancellationToken::new())
        .await
        .unwrap();
    let fields = support::header(&png);
    assert_eq!(
        (fields["width"].as_str(), fields["height"].as_str()),
        ("64", "48")
    );
    std::fs::remove_file(&png).unwrap();

    let words = pics.file("words.heic", b"not a heic");
    // Brands that say HEIC, and nothing after them.
    let cut = pics.file("cut.heic", b"\0\0\0\x18ftypheic\0\0\0\0mif1heic");
    for file in [words, cut] {
        match decode(file.clone(), CancellationToken::new()).await {
            Err(JobError::Unsupported(detail)) => assert_eq!(detail, NOT_HEIC, "{file:?}"),
            other => panic!("{file:?}: {other:?}"),
        }
        assert!(files_in(&work).is_empty(), "{file:?}");
    }

    // A cancel is a cancel, not a file the app cannot read.
    let cancel = CancellationToken::new();
    cancel.cancel();
    match decode(fixture("hevc.heic"), cancel).await {
        Err(JobError::Cancelled) => {}
        other => panic!("cancelled: {other:?}"),
    }
    assert!(files_in(&work).is_empty());
}

/// Real iPhone photos (a grid, a rotation, a gain map), in the folder
/// `LK_HEIC_SAMPLES` names; none is kept. Each file's name ends in the
/// sides `heif-info` gives its primary image after its transformations,
/// before the extension: `IMG_1_3024x4032.HEIC`.
#[tokio::test]
#[ignore]
async fn real_iphone_photos_are_decoded_whole() {
    let _encodes = support::heavy().await;
    let folder = std::env::var_os("LK_HEIC_SAMPLES").expect("LK_HEIC_SAMPLES names a folder");
    let pics = Pictures::new();
    let mut files: Vec<PathBuf> = std::fs::read_dir(folder)
        .expect("the samples folder")
        .map(|e| e.unwrap().path())
        .filter(|p| p.is_file())
        .collect();
    files.sort();
    assert!(!files.is_empty(), "no file in LK_HEIC_SAMPLES");
    for (n, file) in files.iter().enumerate() {
        let stem = file.file_stem().unwrap().to_string_lossy().into_owned();
        let sides = stem.rsplit('_').next().unwrap();
        let (width, height) = sides
            .split_once('x')
            .unwrap_or_else(|| panic!("{stem}: no WxH at the end of the name"));
        let work = pics.subdir(&format!("work{n}"));
        let png = decode_heic(
            &support::tools(),
            file,
            &work,
            &CancellationToken::new(),
            &JobLimits::NONE,
        )
        .await
        .unwrap_or_else(|e| panic!("{file:?}: {e:?}"));
        let fields = support::header(&png);
        assert_eq!(
            (fields["width"].as_str(), fields["height"].as_str()),
            (width, height),
            "{file:?}"
        );
        println!("{stem}: {width} by {height}");
    }
}
