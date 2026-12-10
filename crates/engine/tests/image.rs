mod support;

use std::ffi::OsString;
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use engine::api::{ImageFormat, ImageSettings, Metadata};
use engine::error::JobError;
use engine::image::{Made, make_image, read_facts};
use engine::settings::JobLimits;
use engine::size::fit;
use engine::tools::run;
use support::{CAMERA, Pictures, header, pixel, profile_description};
use tokio_util::sync::CancellationToken;

const FORMATS: [ImageFormat; 3] = [ImageFormat::Jpeg, ImageFormat::Webp, ImageFormat::Avif];

fn settings(max_width: u32, max_height: u32, max_bytes: u64, format: ImageFormat) -> ImageSettings {
    ImageSettings {
        max_width,
        max_height,
        max_bytes,
        format,
        metadata: Metadata::Keep,
    }
}

struct Outcome {
    result: Result<Made, JobError>,
    progress: Vec<f32>,
}

impl Outcome {
    fn made(self) -> (Made, Vec<f32>) {
        match self.result {
            Ok(made) => (made, self.progress),
            Err(e) => panic!("make_image failed: {e:?}"),
        }
    }

    /// The encodes: every call before the final 1.0.
    fn encodes(progress: &[f32]) -> usize {
        progress.len() - 1
    }
}

async fn make(source: &Path, settings: &ImageSettings, work: &Path) -> Outcome {
    make_with(&support::tools(), source, settings, work, &JobLimits::NONE).await
}

async fn make_with(
    tools: &engine::tools::Tools,
    source: &Path,
    settings: &ImageSettings,
    work: &Path,
    limits: &JobLimits,
) -> Outcome {
    let seen = Mutex::new(Vec::new());
    let progress = |p: f32| seen.lock().unwrap().push(p);
    let result = make_image(
        tools,
        source,
        settings,
        work,
        &progress,
        &CancellationToken::new(),
        limits,
    )
    .await;
    Outcome {
        result,
        progress: seen.into_inner().unwrap(),
    }
}

fn files_in(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .expect("the work directory")
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

fn loader(format: ImageFormat) -> &'static str {
    match format {
        ImageFormat::Jpeg => "jpegload",
        ImageFormat::Webp => "webpload",
        ImageFormat::Avif => "heifload",
    }
}

fn content_type(format: ImageFormat) -> &'static str {
    match format {
        ImageFormat::Jpeg => "image/jpeg",
        ImageFormat::Webp => "image/webp",
        ImageFormat::Avif => "image/avif",
    }
}

/// The result is in the format, its sizes are what `Made` says, and it is the
/// only file left in `work`.
fn check_made(made: &Made, format: ImageFormat, work: &Path) {
    let fields = header(&made.path);
    assert_eq!(fields["vips-loader"], loader(format));
    if format == ImageFormat::Avif {
        assert_eq!(fields["heif-compression"], "av1");
    }
    assert_eq!(made.content_type, content_type(format));
    assert_eq!(made.size, std::fs::metadata(&made.path).unwrap().len());
    assert_eq!(made.path.parent(), Some(work));
    assert_eq!(
        files_in(work),
        vec![
            made.path
                .file_name()
                .unwrap()
                .to_string_lossy()
                .into_owned()
        ]
    );
}

fn progress_is_regular(progress: &[f32]) {
    let n = Outcome::encodes(progress);
    for (i, p) in progress[..n].iter().enumerate() {
        let want = 1.0 - 0.5f32.powi(i as i32 + 1);
        assert!((p - want).abs() < 1e-6, "progress {i}: {p} not {want}");
    }
    assert_eq!(progress[n], 1.0);
}

#[test]
fn fit_table() {
    assert_eq!(fit(4000, 3000, 2048, 2048), (2048, 1536));
    assert_eq!(fit(3000, 4000, 2048, 2048), (1536, 2048));
    assert_eq!(fit(800, 600, 2048, 2048), (800, 600));
    assert_eq!(fit(4000, 3000, 1000, 100), (133, 100));
    assert_eq!(fit(65535, 1, 100, 100), (100, 1));
    assert_eq!(fit(1, 65535, 100, 100), (1, 100));
    assert_eq!(fit(5, 5, 1, 1), (1, 1));
}

#[tokio::test]
async fn image_fits_every_limit() {
    let _encodes = support::heavy().await;
    let pics = Pictures::new();
    let flat = pics.flat(3000, 2000);
    let photo = pics.photo(3000, 2000);
    let small = pics.photo(300, 200);

    for format in FORMATS {
        let work = pics.subdir(&format!("work-{format:?}"));

        let (made, progress) = make(&flat, &settings(1200, 1200, 5_000_000, format), &work)
            .await
            .made();
        check_made(&made, format, &work);
        assert_eq!((made.width, made.height), (1200, 800), "{format:?} flat");
        assert!(made.size <= 5_000_000);
        assert_eq!(progress, vec![0.5, 1.0], "{format:?}: one encode");

        // The quality search: two encodes, then at most five more.
        let (made, progress) = make(&photo, &settings(1200, 1200, 400_000, format), &work)
            .await
            .made();
        check_made(&made, format, &work);
        assert_eq!((made.width, made.height), (1200, 800), "{format:?} photo");
        assert!(made.size <= 400_000, "{format:?}: {} bytes", made.size);
        // 90 did not fit, 60 did, and at least one search encode followed.
        let encodes = Outcome::encodes(&progress);
        assert!((3..=7).contains(&encodes), "{format:?}: {progress:?}");
        progress_is_regular(&progress);

        let (made, progress) = make(&photo, &settings(1200, 1200, 20_000, format), &work)
            .await
            .made();
        check_made(&made, format, &work);
        assert!(made.size <= 20_000, "{format:?}: {} bytes", made.size);
        assert!(made.width < 1200 && made.height < 800, "{format:?} shrunk");
        let proportional = made.width as f64 * 2000.0 / 3000.0;
        assert!(
            (proportional - made.height as f64).abs() <= 1.0,
            "{format:?}: {} by {}",
            made.width,
            made.height
        );
        progress_is_regular(&progress);

        let (made, _) = make(&small, &settings(1200, 1200, 5_000_000, format), &work)
            .await
            .made();
        check_made(&made, format, &work);
        assert_eq!((made.width, made.height), (300, 200), "{format:?} small");
    }
}

#[tokio::test]
async fn image_that_cannot_fit() {
    let _encodes = support::heavy().await;
    let pics = Pictures::new();
    let photo = pics.photo(64, 64);
    let work = pics.subdir("work");
    let outcome = make(&photo, &settings(64, 64, 10, ImageFormat::Avif), &work).await;
    match outcome.result {
        Err(JobError::Encoder(detail)) => {
            assert_eq!(detail, "cannot fit 10 bytes, even at 1 pixel a side");
        }
        other => panic!("not an encoder error: {other:?}"),
    }
    assert!(
        files_in(&work).is_empty(),
        "left behind: {:?}",
        files_in(&work)
    );
}

#[tokio::test]
async fn image_keeps_what_it_had() {
    let _encodes = support::heavy().await;
    let pics = Pictures::new();
    let source = pics.from_a_camera(&pics.with_p3(&pics.photo(4000, 3000)), 6);
    let before = header(&source);
    assert_eq!(
        (before["width"].as_str(), before["height"].as_str()),
        ("4000", "3000")
    );
    assert_eq!(before["orientation"], "6");
    assert!(before["exif-ifd0-Model"].starts_with(CAMERA));
    assert!(before["exif-ifd0-DateTime"].starts_with("2024:05:06 07:08:09"));
    assert!(before.contains_key("exif-ifd3-GPSLatitude"));
    let description = profile_description(&source);
    assert!(
        description.contains("P3"),
        "the source's profile: {description}"
    );

    let work = pics.subdir("work");
    let (made, _) = make(
        &source,
        &settings(1000, 1000, 5_000_000, ImageFormat::Jpeg),
        &work,
    )
    .await
    .made();
    check_made(&made, ImageFormat::Jpeg, &work);
    let after = header(&made.path);
    assert_eq!(
        (after["width"].as_str(), after["height"].as_str()),
        ("1000", "750"),
        "stored as the source was"
    );
    assert_eq!(after["orientation"], "6");
    assert_eq!((made.width, made.height), (750, 1000), "as displayed");
    assert_eq!(after["exif-ifd0-Model"], before["exif-ifd0-Model"]);
    assert_eq!(after["exif-ifd0-DateTime"], before["exif-ifd0-DateTime"]);
    assert_eq!(
        after["exif-ifd3-GPSLatitude"],
        before["exif-ifd3-GPSLatitude"]
    );
    assert_eq!(profile_description(&made.path), description);
}

#[tokio::test]
async fn image_strips_what_it_had() {
    let _encodes = support::heavy().await;
    let pics = Pictures::new();
    let source = pics.from_a_camera(&pics.with_p3(&pics.ramp(4000, 3000)), 6);
    let before = header(&source);
    assert_eq!(before["orientation"], "6");
    assert!(before.contains_key("exif-ifd3-GPSLatitude"));
    for format in FORMATS {
        let work = pics.subdir(&format!("work-{format:?}"));
        let stripped = ImageSettings {
            metadata: Metadata::Strip,
            ..settings(1000, 1000, 5_000_000, format)
        };
        let (made, _) = make(&source, &stripped, &work).await.made();
        check_made(&made, format, &work);
        let after = header(&made.path);
        let kept: Vec<&String> = after
            .keys()
            .filter(|k| k.starts_with("exif-") || *k == "xmp-data" || *k == "iptc-data")
            .collect();
        assert!(kept.is_empty(), "{format:?} keeps {kept:?}");
        let description = profile_description(&made.path);
        assert!(description.contains("P3"), "{format:?}: {description}");
        let facts = read_facts(
            &support::tools(),
            &made.path,
            &CancellationToken::new(),
            None,
        )
        .await
        .unwrap();
        assert_eq!(facts.orientation, 1, "{format:?}");
        assert_eq!(
            (after["width"].as_str(), after["height"].as_str()),
            ("750", "1000"),
            "{format:?} is stored upright"
        );
        assert_eq!((made.width, made.height), (750, 1000));
        // Upright: the stored left column, dark, is now the top.
        let top = pixel(&made.path, 375, 2);
        let bottom = pixel(&made.path, 375, 997);
        assert!(top.iter().all(|v| *v < 60.0), "{format:?} top {top:?}");
        assert!(
            bottom.iter().all(|v| *v > 190.0),
            "{format:?} bottom {bottom:?}"
        );
    }
}

#[tokio::test]
async fn a_stripped_ultra_hdr_loses_its_gain_map() {
    let _encodes = support::heavy().await;
    let pics = Pictures::new();
    let source = pics.ultra_hdr(64, 48);
    for (metadata, loader) in [(Metadata::Strip, "jpegload"), (Metadata::Keep, "uhdrload")] {
        let work = pics.subdir(&format!("work-{metadata:?}"));
        let asked = ImageSettings {
            metadata,
            ..settings(32, 32, 5_000_000, ImageFormat::Jpeg)
        };
        let (made, _) = make(&source, &asked, &work).await.made();
        assert_eq!(header(&made.path)["vips-loader"], loader, "{metadata:?}");
    }
}

#[tokio::test]
async fn odd_images() {
    let _encodes = support::heavy().await;
    let pics = Pictures::new();
    let work = pics.subdir("work");
    let jpeg = settings(1000, 1000, 5_000_000, ImageFormat::Jpeg);
    let webp = settings(1000, 1000, 5_000_000, ImageFormat::Webp);

    let alpha = pics.with_alpha(400, 300);
    assert_eq!(pixel(&alpha, 0, 0)[3], 0.0, "the source is clear there");
    let (made, _) = make(&alpha, &jpeg, &work).await.made();
    check_made(&made, ImageFormat::Jpeg, &work);
    assert_eq!(header(&made.path)["bands"], "3");
    let white = pixel(&made.path, 0, 0);
    assert!(white.iter().all(|v| *v >= 250.0), "not white: {white:?}");
    std::fs::remove_file(&made.path).unwrap();

    let (made, _) = make(&pics.cmyk(400, 300), &webp, &work).await.made();
    check_made(&made, ImageFormat::Webp, &work);
    assert_eq!(header(&made.path)["format"], "uchar");
    std::fs::remove_file(&made.path).unwrap();
    let (made, _) = make(&pics.sixteen_bit(400, 300), &jpeg, &work).await.made();
    check_made(&made, ImageFormat::Jpeg, &work);
    assert_eq!(header(&made.path)["format"], "uchar");
    std::fs::remove_file(&made.path).unwrap();

    let animated = pics.animated();
    assert_eq!(header(&animated)["n-pages"], "3");
    let (made, _) = make(&animated, &jpeg, &work).await.made();
    check_made(&made, ImageFormat::Jpeg, &work);
    let fields = header(&made.path);
    assert_eq!((made.width, made.height), (64, 48));
    assert_eq!(
        (fields["width"].as_str(), fields["height"].as_str()),
        ("64", "48")
    );
    assert!(!fields.contains_key("n-pages") || fields["n-pages"] == "1");

    std::fs::remove_file(&made.path).unwrap();

    // An Ultra HDR JPEG is a JPEG.
    let ultra = pics.ultra_hdr(600, 400);
    assert_eq!(header(&ultra)["vips-loader"], "uhdrload");
    for format in FORMATS {
        let (made, _) = make(&ultra, &settings(300, 300, 5_000_000, format), &work)
            .await
            .made();
        let read_as = &header(&made.path)["vips-loader"];
        match format {
            // The gain map is kept, so the result is Ultra HDR too.
            ImageFormat::Jpeg => assert_eq!(read_as, "uhdrload"),
            _ => assert_eq!(read_as, loader(format)),
        }
        assert_eq!(made.content_type, content_type(format));
        assert_eq!(
            (made.width, made.height),
            (300, 200),
            "{format:?} Ultra HDR"
        );
        assert_eq!(files_in(&work).len(), 1);
        std::fs::remove_file(&made.path).unwrap();
    }

    for file in [
        pics.file("empty.jpg", b""),
        pics.file("p.jpg", b"not a picture, only words\n"),
    ] {
        match make(&file, &jpeg, &work).await.result {
            Err(JobError::Unsupported(detail)) => {
                assert_eq!(detail, "not an image the app can read", "{file:?}");
            }
            other => panic!("{file:?}: {other:?}"),
        }
        assert!(files_in(&work).is_empty());
    }
    // A GIF is its first frame, not five stacked.
    let gif = pics.animated_gif();
    assert_eq!(header(&gif)["n-pages"], "5");
    let (made, _) = make(&gif, &webp, &work).await.made();
    check_made(&made, ImageFormat::Webp, &work);
    assert_eq!((made.width, made.height), (40, 30));
    let fields = header(&made.path);
    assert_eq!(
        (fields["width"].as_str(), fields["height"].as_str()),
        ("40", "30")
    );
    std::fs::remove_file(&made.path).unwrap();
    let (made, _) = make(&pics.gif(40, 30), &jpeg, &work).await.made();
    check_made(&made, ImageFormat::Jpeg, &work);
    std::fs::remove_file(&made.path).unwrap();

    // A HEIC is decoded by FFmpeg first; its PNG goes with the job.
    let (made, _) = make(&pics.heic(), &jpeg, &work).await.made();
    check_made(&made, ImageFormat::Jpeg, &work);
    assert_eq!((made.width, made.height), (64, 48));
    std::fs::remove_file(&made.path).unwrap();
    let cut = pics.file("cut.heic", b"\0\0\0\x18ftypheic\0\0\0\0mif1heic");
    match make(&cut, &jpeg, &work).await.result {
        Err(JobError::Unsupported(detail)) => {
            assert_eq!(detail, "not a HEIC image the app can read");
        }
        other => panic!("a cut HEIC: {other:?}"),
    }
    assert!(files_in(&work).is_empty());

    // A loader that is not one of those named.
    match make(&pics.file("p.ppm", b"P3\n1 1\n255\n0 0 0\n"), &jpeg, &work)
        .await
        .result
    {
        Err(JobError::Unsupported(detail)) => {
            assert_eq!(
                detail,
                "not a JPEG, PNG, WebP, TIFF, GIF or AVIF image (ppmload)"
            );
        }
        other => panic!("a PPM: {other:?}"),
    }
    assert!(files_in(&work).is_empty());
}

/// With a pixel limit set, a HEIC's sides come from ffprobe before FFmpeg
/// decodes it: with no `ffmpeg` to run, a grid over the limit is still
/// refused as too large, so the decode never began. Without a limit, no
/// probe runs: with no `ffprobe`, the HEIC is made all the same.
#[tokio::test]
async fn a_heic_over_the_pixel_limit_is_refused_before_it_is_decoded() {
    let _encodes = support::heavy().await;
    let pics = Pictures::new();
    let work = pics.subdir("work");
    let heic = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/tiled.heic");
    let jpeg = settings(1000, 1000, 5_000_000, ImageFormat::Jpeg);
    let limited = |most: u64| JobLimits {
        max_pixels: Some(most),
        ..JobLimits::NONE
    };
    let missing = pics.dir().join("missing");

    let no_ffmpeg = engine::tools::Tools {
        ffmpeg: missing.join("ffmpeg"),
        ..support::tools()
    };
    let outcome = make_with(&no_ffmpeg, &heic, &jpeg, &work, &limited(320 * 240 - 1)).await;
    match outcome.result {
        Err(JobError::Unsupported(detail)) => {
            assert_eq!(detail, "the picture is too large (320 by 240)");
        }
        other => panic!("over the limit: {other:?}"),
    }
    assert!(files_in(&work).is_empty());

    // At the limit it is made.
    let (made, _) = make_with(&support::tools(), &heic, &jpeg, &work, &limited(320 * 240))
        .await
        .made();
    assert_eq!((made.width, made.height), (240, 320));
    std::fs::remove_file(&made.path).unwrap();

    let no_ffprobe = engine::tools::Tools {
        ffprobe: missing.join("ffprobe"),
        ..support::tools()
    };
    let (made, _) = make_with(&no_ffprobe, &heic, &jpeg, &work, &JobLimits::NONE)
        .await
        .made();
    check_made(&made, ImageFormat::Jpeg, &work);
    assert_eq!((made.width, made.height), (240, 320));
}

#[tokio::test]
async fn forged_header_lines_are_not_read() {
    let _encodes = support::heavy().await;
    let pics = Pictures::new();
    let forged = pics.forged(4000, 3000);
    let work = pics.subdir("work");
    let facts = read_facts(&support::tools(), &forged, &CancellationToken::new(), None)
        .await
        .unwrap();
    assert_eq!(
        (
            facts.loader.as_str(),
            facts.width,
            facts.height,
            facts.orientation
        ),
        ("pngload", 4000, 3000, 1)
    );
    let (made, _) = make(
        &forged,
        &settings(100, 1000, 5_000_000, ImageFormat::Jpeg),
        &work,
    )
    .await
    .made();
    check_made(&made, ImageFormat::Jpeg, &work);
    assert!(made.width <= 100 && made.height <= 1000, "{made:?}");
    assert_eq!((made.width, made.height), (100, 75));
}

#[tokio::test]
async fn awkward_paths() {
    let _encodes = support::heavy().await;
    let pics = Pictures::new();
    let photo = pics.photo(300, 200);
    let dir = pics.subdir("a dir, with [brackets] é");
    let work = pics.subdir("work [1], é");
    let jpeg = settings(100, 100, 5_000_000, ImageFormat::Jpeg);
    for name in ["a [1].jpg", "b [2]", "-c.jpg", "d[Q=1]"] {
        let source = dir.join(name);
        std::fs::copy(&photo, &source).unwrap();
        let (made, _) = make(&source, &jpeg, &work).await.made();
        check_made(&made, ImageFormat::Jpeg, &work);
        assert_eq!((made.width, made.height), (100, 66), "{name}");
        assert!(source.exists(), "{name}: the original is left alone");
        std::fs::remove_file(&made.path).unwrap();
    }
    let facts = read_facts(
        &support::tools(),
        &dir.join("a [1].jpg"),
        &CancellationToken::new(),
        None,
    )
    .await
    .unwrap();
    assert_eq!(
        (
            facts.loader.as_str(),
            facts.width,
            facts.height,
            facts.orientation
        ),
        ("jpegload", 300, 200, 1)
    );
}

#[tokio::test]
async fn cancel_kills_the_tool() {
    let _encodes = support::alone().await;
    let pics = Pictures::new();
    let photo = pics.photo(6000, 4000);
    let work = pics.subdir("work");
    let cancel = CancellationToken::new();
    let fire = cancel.clone();
    let fired = std::sync::Arc::new(Mutex::new(None));
    let at = fired.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(50)).await;
        *at.lock().unwrap() = Some(Instant::now());
        fire.cancel();
    });
    let result = make_image(
        &support::tools(),
        &photo,
        &settings(4000, 4000, 1_000, ImageFormat::Avif),
        &work,
        &|_| {},
        &cancel,
        &JobLimits::NONE,
    )
    .await;
    let ended = Instant::now();
    assert!(matches!(result, Err(JobError::Cancelled)), "{result:?}");
    let fired = fired.lock().unwrap().expect("the cancel fired");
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
    // No tool of this test is left: each child it ran names its photograph.
    tokio::time::sleep(Duration::from_millis(100)).await;
    let left = support::children(&[photo.to_str().unwrap()]);
    assert!(left.is_empty(), "still running: {left:?}");
}

#[tokio::test]
async fn a_missing_tool_is_an_encoder_error() {
    let missing = Path::new("lk-no-such-tool");
    match run(missing, &[], &CancellationToken::new(), None).await {
        Err(JobError::Encoder(detail)) => {
            assert!(detail.contains("lk-no-such-tool"), "{detail}");
        }
        other => panic!("{:?}", other.map(|r| r.ok)),
    }
}

#[tokio::test]
async fn run_keeps_a_bounded_part_of_large_output() {
    // Five megabytes on each output: read while waiting, so the child never blocks.
    let (shell, script): (&str, &str) = if cfg!(windows) {
        (
            "powershell",
            "[Console]::Out.Write('a' * 5000000); [Console]::Error.Write('b' * 5000000); [Console]::Out.Write([char]10); [Console]::Error.Write('the last line' + [char]10)",
        )
    } else {
        (
            "/bin/sh",
            "head -c 5000000 /dev/zero | tr '\\0' a; head -c 5000000 /dev/zero | tr '\\0' b >&2; echo; echo 'the last line' >&2",
        )
    };
    let flag = if cfg!(windows) { "-Command" } else { "-c" };
    let args: Vec<OsString> = vec![flag.into(), script.into()];
    let ran = tokio::time::timeout(
        Duration::from_secs(20),
        run(Path::new(shell), &args, &CancellationToken::new(), None),
    )
    .await
    .expect("no deadlock")
    .expect("ran");
    assert!(ran.ok);
    assert!(ran.stdout.len() <= 1 << 20, "{}", ran.stdout.len());
    assert!(ran.stderr.len() <= 1 << 20, "{}", ran.stderr.len());
    assert!(ran.stdout.starts_with('a'));
    assert!(ran.stderr.ends_with("the last line\n"), "the end is kept");
}

#[tokio::test]
async fn with_no_limit_no_picture_is_too_large() {
    let _encodes = support::heavy().await;
    let pics = Pictures::new();
    let work = pics.subdir("work");
    // 65535 by 65535, more than 4 billion pixels in 69 bytes, and no limit
    // set: not refused for its size. The test stops where the limit would
    // have been: no `vips` to run, so the first encode fails at once.
    let huge = pics.claims(65535, 65535);
    let no_vips = engine::tools::Tools {
        vips: pics.subdir("no-tools").join("vips"),
        ..support::tools()
    };
    let outcome = make_with(
        &no_vips,
        &huge,
        &settings(800, 800, 100_000, ImageFormat::Webp),
        &work,
        &JobLimits::NONE,
    )
    .await;
    match &outcome.result {
        Err(JobError::Encoder(detail)) => {
            assert!(detail.starts_with("cannot run vips"), "{detail}")
        }
        other => panic!("{other:?}"),
    }
    assert!(
        files_in(&work).is_empty(),
        "left behind: {:?}",
        files_in(&work)
    );
}

#[tokio::test]
async fn a_picture_over_its_megapixels_is_refused_before_it_is_decoded() {
    let _encodes = support::heavy().await;
    let pics = Pictures::new();
    let work = pics.subdir("work");
    let one = JobLimits {
        max_pixels: Some(1_000_000),
        ..JobLimits::NONE
    };
    let two = pics.claims(2000, 1000);
    let started = Instant::now();
    let outcome = make_with(
        &support::tools(),
        &two,
        &settings(800, 800, 100_000, ImageFormat::Webp),
        &work,
        &one,
    )
    .await;
    match outcome.result {
        Err(JobError::Unsupported(detail)) => {
            assert_eq!(detail, "the picture is too large (2000 by 1000)");
        }
        other => panic!("not refused: {other:?}"),
    }
    assert!(
        outcome.progress.is_empty(),
        "an encode ran: {:?}",
        outcome.progress
    );
    assert!(started.elapsed() < Duration::from_secs(20));
    assert!(
        files_in(&work).is_empty(),
        "left behind: {:?}",
        files_in(&work)
    );

    // At the limit itself, one megapixel, the picture is taken (and then
    // fails to decode, its data being nothing).
    let at_limit = pics.claims(1000, 1000);
    let outcome = make_with(
        &support::tools(),
        &at_limit,
        &settings(800, 800, 100_000, ImageFormat::Webp),
        &work,
        &one,
    )
    .await;
    assert!(
        !matches!(&outcome.result, Err(JobError::Unsupported(d)) if d.starts_with("the picture is too large")),
        "{:?}",
        outcome.result.err()
    );
}

#[tokio::test]
async fn the_shrink_goes_on_past_twelve_tries() {
    let _encodes = support::heavy().await;
    let pics = Pictures::new();
    let work = pics.subdir("work");
    // Wide enough that twelve halvings leave more than a pixel, under a size
    // nothing reaches: the shrink goes on to 1 by 1.
    let strip = pics.flat(16_000, 2);
    let outcome = make(
        &strip,
        &settings(16_000, 16_000, 1, ImageFormat::Jpeg),
        &work,
    )
    .await;
    // Quality 90, quality 60, then more than twelve smaller tries: one
    // progress value each, and no final 1.0.
    assert!(outcome.progress.len() > 14, "{:?}", outcome.progress);
    match outcome.result {
        Err(JobError::Encoder(detail)) => {
            assert_eq!(detail, "cannot fit 1 bytes, even at 1 pixel a side");
        }
        other => panic!("not an encoder error: {other:?}"),
    }
    assert!(
        files_in(&work).is_empty(),
        "left behind: {:?}",
        files_in(&work)
    );
}

#[tokio::test]
async fn a_tool_that_takes_too_long_is_ended() {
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
        Duration::from_secs(20),
        run(
            Path::new(program),
            &args,
            &CancellationToken::new(),
            Some(Duration::from_millis(500)),
        ),
    )
    .await
    .expect("the limit ends the tool");
    match ran {
        Err(JobError::Encoder(detail)) => assert_eq!(detail, "the tool took too long"),
        other => panic!("{:?}", other.map(|r| r.ok)),
    }
    assert!(started.elapsed() >= Duration::from_millis(500));
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "{:?}",
        started.elapsed()
    );
    let needle = if cfg!(windows) {
        "Start-Sleep -Seconds 37"
    } else {
        "sleep 37"
    };
    let left = support::children(&[needle]);
    assert!(left.is_empty(), "still running: {left:?}");

    // With no limit, a tool that outlasts that half second runs to its end.
    let (program, args): (&str, Vec<OsString>) = if cfg!(windows) {
        (
            "powershell",
            vec!["-Command".into(), "Start-Sleep -Seconds 1".into()],
        )
    } else {
        ("sleep", vec!["1".into()])
    };
    let ran = run(Path::new(program), &args, &CancellationToken::new(), None).await;
    assert!(ran.as_ref().is_ok_and(|r| r.ok), "{:?}", ran.map(|r| r.ok));
}

#[tokio::test]
async fn a_file_in_the_vips_format_is_refused_before_any_tool_runs() {
    let _encodes = support::heavy().await;
    let pics = Pictures::new();
    let work = pics.subdir("work");
    let saved = pics.saved_as_vips(&pics.photo(64, 48));
    assert_eq!(header(&saved)["vips-loader"], "jpegload", "the forgery");
    let bytes = std::fs::read(&saved).unwrap();
    assert_eq!(bytes[..4], [0xb6, 0xa6, 0xf2, 0x08]);
    let named_jpeg = pics.file("saved.jpg", &bytes);
    let mut reversed = vec![0x08, 0xf2, 0xa6, 0xb6];
    reversed.extend_from_slice(&bytes[4..]);
    let reversed = pics.file("other-order.jpg", &reversed);
    // Tools that cannot run: a tool run would fail the job as `Encoder`.
    let missing = engine::tools::Tools::in_dir(&pics.subdir("no-tools"));
    for file in [&saved, &named_jpeg, &reversed] {
        for tools in [support::tools(), missing.clone()] {
            match read_facts(&tools, file, &CancellationToken::new(), None).await {
                Err(JobError::Unsupported(detail)) => {
                    assert_eq!(detail, "not an image the app can read", "{file:?}");
                }
                other => panic!("{file:?}: {other:?}"),
            }
            let made = make_image(
                &tools,
                file,
                &settings(800, 800, 100_000, ImageFormat::Webp),
                &work,
                &|_| {},
                &CancellationToken::new(),
                &JobLimits::NONE,
            )
            .await;
            assert!(
                matches!(&made, Err(JobError::Unsupported(d)) if d == "not an image the app can read"),
                "{file:?}: {made:?}"
            );
        }
    }
    assert!(
        files_in(&work).is_empty(),
        "left behind: {:?}",
        files_in(&work)
    );
}

#[test]
fn pictures_are_made_in_a_directory_with_a_space() {
    // A Windows profile named "First Last" puts one in the temporary directory.
    let parent = tempfile::tempdir().unwrap();
    let spaced = parent.path().join("First Last");
    std::fs::create_dir(&spaced).unwrap();
    let pics = Pictures::new_in(&spaced);
    // Both join bands from a list of files, which libvips splits at spaces.
    let photo = pics.photo(64, 48);
    assert_eq!(header(&photo)["width"], "64");
    let alpha = pics.with_alpha(40, 30);
    assert_eq!(header(&alpha)["bands"], "4");
}
