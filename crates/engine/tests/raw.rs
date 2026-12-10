#[path = "support/raws.rs"]
mod raws;
mod support;

use std::ops::Deref;
use std::path::PathBuf;
use std::time::Duration;

use engine::error::JobError;
use engine::ranged::PAST_END;
use engine::ranged::Reader;
use engine::raw::{
    NO_PREVIEW, NOT_RAW, Preview, embedded_jpeg, extract_to, extract_to_in_chunks, with_orientation,
};

/// A `Reader` of `bytes` written to a file in a folder of its own, which
/// goes with it.
struct Held {
    reader: Reader,
    _dir: tempfile::TempDir,
}

impl Deref for Held {
    type Target = Reader;
    fn deref(&self) -> &Reader {
        &self.reader
    }
}

fn reader(bytes: &[u8]) -> Held {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("original.raw");
    std::fs::write(&file, bytes).unwrap();
    Held {
        reader: Reader::file(file, bytes.len() as u64),
        _dir: dir,
    }
}

/// `bytes` in a file of a folder of its own, which goes with it.
fn temp_file(bytes: &[u8]) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("preview.jpg");
    std::fs::write(&file, bytes).unwrap();
    (dir, file)
}

/// The preview `extract_to` writes, read back.
async fn extract(r: &Reader, p: &Preview) -> Result<Vec<u8>, JobError> {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("preview.jpg");
    extract_to(r, p, &file).await?;
    Ok(std::fs::read(&file).unwrap())
}

#[tokio::test]
async fn a_raf_gives_the_jpeg_its_header_points_to() {
    let jpeg = raws::jpeg_stub(1600, 1067);
    let raf = raws::raf(&jpeg, 100_000);
    let r = reader(&raf);
    let p = embedded_jpeg(&r).await.unwrap();
    assert_eq!(
        (p.width, p.height, p.length, p.orientation),
        (1600, 1067, jpeg.len() as u64, None)
    );
    assert_eq!(extract(&r, &p).await.unwrap(), jpeg);
}

#[tokio::test]
async fn each_tiff_family_gives_its_largest_jpeg_and_its_orientation() {
    let jpeg = raws::jpeg_stub(6000, 4000);
    for family in raws::FAMILIES {
        let r = reader(&raws::tiff_raw(family, &jpeg, 8));
        let p = embedded_jpeg(&r)
            .await
            .unwrap_or_else(|e| panic!("{family:?}: {e:?}"));
        assert_eq!(
            (p.width, p.height, p.orientation),
            (6000, 4000, Some(8)),
            "{family:?}"
        );
        assert_eq!(p.length, jpeg.len() as u64, "{family:?}");
        assert_eq!(
            extract(&r, &p).await.unwrap(),
            with_orientation(&jpeg, 8),
            "{family:?}"
        );
    }
}

#[tokio::test]
async fn a_raw_with_no_jpeg_holds_no_picture() {
    assert!(
        matches!(embedded_jpeg(&reader(&raws::no_jpeg())).await, Err(JobError::Unsupported(d)) if d == NO_PREVIEW)
    );
    assert!(
        matches!(embedded_jpeg(&reader(b"definitely not a raw file")).await, Err(JobError::Unsupported(d)) if d == NOT_RAW)
    );
}

#[tokio::test]
async fn a_jpeg_under_160_px_on_its_long_side_is_refused() {
    let small = raws::raf(&raws::jpeg_stub(159, 100), 1000);
    assert!(
        matches!(embedded_jpeg(&reader(&small)).await, Err(JobError::Unsupported(d)) if d == "the RAW file's own picture is too small (159 by 100)")
    );
    assert!(
        embedded_jpeg(&reader(&raws::raf(&raws::jpeg_stub(160, 100), 1000)))
            .await
            .is_ok()
    );
}

#[tokio::test]
async fn a_loop_or_an_offset_past_the_end_ends_the_walk() {
    let _alone = support::alone().await;
    // IFD0's next IFD is IFD0 itself, and a SubIFD points past the end
    let looped = raws::looped(&raws::jpeg_stub(2000, 1000));
    let p = tokio::time::timeout(Duration::from_secs(1), embedded_jpeg(&reader(&looped)))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(p.width, 2000);
}

#[tokio::test]
async fn sixty_four_ifds_of_many_subifds_take_a_bounded_number_of_reads() {
    let r = reader(&raws::many_subifds(&raws::jpeg_stub(2000, 1000)));
    let p = embedded_jpeg(&r).await.unwrap();
    assert_eq!(p.width, 2000);
    // at most 64 IFDs, each a count, its entries and one SubIFD list, then the JPEG
    assert!(r.reads() <= 64 * 3 + 4, "{} reads", r.reads());
}

#[tokio::test]
async fn a_damaged_jpeg_beside_a_good_one_is_passed_over() {
    let good = raws::jpeg_stub(6000, 4000);
    for damaged_first in [true, false] {
        let p = embedded_jpeg(&reader(&raws::damaged_beside(&good, damaged_first)))
            .await
            .unwrap_or_else(|e| panic!("damaged first {damaged_first}: {e:?}"));
        assert_eq!(
            (p.width, p.height),
            (6000, 4000),
            "damaged first {damaged_first}"
        );
    }
}

#[tokio::test]
async fn the_cap_keeps_the_first_children_that_fit() {
    let p = embedded_jpeg(&reader(&raws::capped())).await.unwrap();
    assert_eq!((p.width, p.height), (1000, 800));
}

#[tokio::test]
async fn a_tie_goes_to_the_longer_jpeg_and_sof1_and_sof2_count() {
    let short = raws::jpeg_with(0xC0, 3000, 2000, 0);
    let long = raws::jpeg_with(0xC2, 3000, 2000, 500);
    for (first, second) in [(&short, &long), (&long, &short)] {
        let p = embedded_jpeg(&reader(&raws::two_jpegs(first, second)))
            .await
            .unwrap();
        assert_eq!(p.length, long.len() as u64);
    }
    let extended = raws::jpeg_with(0xC1, 2000, 1500, 0);
    let p = embedded_jpeg(&reader(&raws::two_jpegs(
        &raws::jpeg_stub(1000, 800),
        &extended,
    )))
    .await
    .unwrap();
    assert_eq!((p.width, p.height), (2000, 1500));
    // SOF3 (lossless) and other SOFs are never candidates, however large.
    let p = embedded_jpeg(&reader(&raws::two_jpegs(
        &raws::lossless_stub(8000, 5000),
        &raws::jpeg_with(0xC9, 7000, 5000, 0),
    )))
    .await;
    assert!(matches!(p, Err(JobError::Unsupported(d)) if d == NO_PREVIEW));
}

#[tokio::test]
async fn a_cr3_gives_its_full_size_jpeg_over_its_prvw() {
    let full = raws::jpeg_stub(6000, 4000);
    let prvw = raws::jpeg_stub(1620, 1080);
    let r = reader(&raws::cr3(&full, &prvw, 6));
    let p = embedded_jpeg(&r).await.unwrap();
    assert_eq!((p.width, p.height, p.orientation), (6000, 4000, Some(6)));
    // where lk-web's test of the same file finds it
    assert_eq!((p.offset, p.length), (531, 41));
    assert_eq!(extract(&r, &p).await.unwrap(), with_orientation(&full, 6));
    // the first track's sample is not a JPEG
    let only_prvw = raws::cr3(&[], &prvw, 1);
    let p = embedded_jpeg(&reader(&only_prvw)).await.unwrap();
    assert_eq!((p.width, p.offset, p.orientation), (1620, 482, Some(1)));
    // the PRVW is the larger; CMT1 states no orientation
    let p = embedded_jpeg(&reader(&raws::cr3(&raws::jpeg_stub(1000, 667), &prvw, 0)))
        .await
        .unwrap();
    assert_eq!((p.width, p.offset, p.orientation), (1620, 470, None));
    // a tie goes to the longer
    let long = raws::jpeg_with(0xC0, 2000, 1000, 100);
    let short = raws::jpeg_stub(2000, 1000);
    for (track, preview) in [(&short, &long), (&long, &short)] {
        let p = embedded_jpeg(&reader(&raws::cr3(track, preview, 1)))
            .await
            .unwrap();
        assert_eq!(p.length, long.len() as u64);
    }
}

#[tokio::test]
async fn a_damaged_cr3_gives_what_is_left_of_it() {
    let full = raws::jpeg_stub(6000, 4000);
    let prvw = raws::jpeg_stub(1620, 1080);
    let cr3 = raws::cr3(&full, &prvw, 6);
    // the track's sample cut off by the end of the file
    let cut = &cr3[..cr3.len() - 10];
    let p = embedded_jpeg(&reader(cut)).await.unwrap();
    assert_eq!((p.width, p.orientation), (1620, Some(6)));
    // a file that ends inside moov, and one cut at every length: none fails
    // but as holding no picture
    for end in [400, 200, 100, 40, 30, 12] {
        let p = embedded_jpeg(&reader(&cr3[..end])).await;
        assert!(
            matches!(&p, Err(JobError::Unsupported(d)) if d == NO_PREVIEW || d == NOT_RAW),
            "{end}: {p:?}"
        );
    }
    for end in 0..cr3.len() {
        if let Err(e) = embedded_jpeg(&reader(&cr3[..end])).await {
            assert!(matches!(e, JobError::Unsupported(_)), "{end}: {e:?}");
        }
    }
}

#[tokio::test]
async fn a_cr3_reads_at_most_256_boxes_a_level() {
    let full = raws::jpeg_stub(6000, 4000);
    let prvw = raws::jpeg_stub(1620, 1080);
    // ftyp, 254 free and moov make 256: the track is read, the PRVW after it is not
    let r = reader(&raws::cr3_behind_free_boxes(&full, &prvw, 1, 254));
    assert_eq!(embedded_jpeg(&r).await.unwrap().width, 6000);
    let r = reader(&raws::cr3_behind_free_boxes(&prvw, &full, 1, 254));
    assert_eq!(embedded_jpeg(&r).await.unwrap().width, 1620);
    // moov past the 256th box
    let r = reader(&raws::cr3_behind_free_boxes(&full, &prvw, 1, 10_000));
    let p = embedded_jpeg(&r).await;
    assert!(matches!(p, Err(JobError::Unsupported(d)) if d == NO_PREVIEW));
    assert!(r.reads() <= 256 + 1, "{} reads", r.reads());
}

/// One file per container, from raw.pixls.us, in the folder `LK_RAW_SAMPLES`
/// names; none is kept in the repository.
#[tokio::test]
#[ignore]
async fn real_raws_give_a_preview_of_at_least_1600_px() {
    let dir = std::env::var("LK_RAW_SAMPLES").expect("LK_RAW_SAMPLES");
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|f| f.is_file() && !f.file_name().unwrap().to_string_lossy().starts_with('.'))
        .collect();
    files.sort();
    assert!(!files.is_empty(), "no file in LK_RAW_SAMPLES");
    for file in files {
        let size = std::fs::metadata(&file).unwrap().len();
        let r = Reader::file(file.clone(), size);
        let p = embedded_jpeg(&r)
            .await
            .unwrap_or_else(|e| panic!("{file:?}: {e:?}"));
        println!(
            "{}: {} by {}, {} bytes at {}, orientation {:?}, {} reads",
            file.file_name().unwrap().to_string_lossy(),
            p.width,
            p.height,
            p.length,
            p.offset,
            p.orientation,
            r.reads()
        );
        assert!(p.width.max(p.height) >= 1600, "{file:?}: {p:?}");
        let (_dir, jpeg) = temp_file(&extract(&r, &p).await.unwrap());
        let fields = support::header(&jpeg);
        assert_eq!(
            (
                fields["vips-loader"].as_str(),
                fields["width"].parse::<u32>().unwrap()
            ),
            ("jpegload", p.width),
            "{file:?}"
        );
    }
}

#[test]
fn the_orientation_is_written_into_the_jpeg() {
    let out = with_orientation(&raws::jpeg_stub(10, 10), 6);
    assert_eq!(&out[..4], b"\xff\xd8\xff\xe1");
    assert_eq!(&out[6..12], b"Exif\0\0");
    let twice = with_orientation(&out, 3);
    assert_eq!(twice.windows(6).filter(|w| w == b"Exif\0\0").count(), 1);
    // MM, IFD0 at 8, one entry: 0x0112 SHORT 1 = 3, next 0
    assert_eq!(
        &twice[12..38],
        b"MM\0*\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\x03\0\0\0\0\0\0"
    );
    // everything after the old APP1 is kept as it was
    assert_eq!(&twice[2 + 36..], &raws::jpeg_stub(10, 10)[2..]);
}

/// The preview is written a chunk at a time, never held whole: the
/// orientation goes into the head of the first chunk and every later byte
/// is written as it was read.
#[tokio::test]
async fn a_preview_is_written_a_chunk_at_a_time() {
    let mut jpeg = raws::jpeg_stub(1600, 1067);
    jpeg.extend((0..10_000u32).map(|i| (i % 251) as u8));
    let r = reader(&raws::tiff_raw(raws::FAMILIES[0], &jpeg, 8));
    let p = embedded_jpeg(&r).await.unwrap();
    assert_eq!((p.length, p.orientation), (jpeg.len() as u64, Some(8)));
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("preview.jpg");
    extract_to_in_chunks(&r, &p, &file, 1000).await.unwrap();
    assert_eq!(std::fs::read(&file).unwrap(), with_orientation(&jpeg, 8));
    // A head longer than the first chunk is written as it was: the JPEG's
    // own EXIF then stands.
    extract_to_in_chunks(&r, &p, &file, 16).await.unwrap();
    assert_eq!(std::fs::read(&file).unwrap(), jpeg);
}

/// A preview said to run far beyond the file fails before a byte is read
/// or held, and writes nothing.
#[tokio::test]
async fn a_preview_said_to_run_past_the_file_fails_and_holds_nothing() {
    let jpeg = raws::jpeg_stub(1600, 1067);
    let raf = raws::raf(&jpeg, 1000);
    let claimed = Preview {
        offset: 160,
        length: 1 << 50,
        width: 1600,
        height: 1067,
        orientation: Some(6),
    };
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("preview.jpg");
    let on_a_drive = reader(&raf);
    let refused = extract_to(&on_a_drive, &claimed, &file).await;
    assert!(
        matches!(&refused, Err(JobError::Unsupported(d)) if d == PAST_END),
        "{refused:?}"
    );
    // At an address no request is made: one would fail as a download.
    let at_an_address = Reader::address(
        url::Url::parse("https://127.0.0.1:9/original").unwrap(),
        raf.len() as u64,
        engine::download::Pacing {
            retry_unit: Duration::from_millis(1),
            idle_limit: Duration::from_millis(100),
        },
        tokio_util::sync::CancellationToken::new(),
    )
    .unwrap();
    let refused = extract_to(&at_an_address, &claimed, &file).await;
    assert!(
        matches!(&refused, Err(JobError::Unsupported(d)) if d == PAST_END),
        "{refused:?}"
    );
    assert!(!file.exists());
}
