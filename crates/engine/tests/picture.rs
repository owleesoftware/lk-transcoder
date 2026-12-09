use engine::api::{Frame, ImageFormat, ImageSettings, Metadata, PictureSettings, SourceKind};
use engine::picture::{RAW_EXTENSIONS, is_hevc_heif, source_of};
use serde_json::json;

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
