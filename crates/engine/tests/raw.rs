#[path = "support/raws.rs"]
mod raws;
mod support;

use std::ops::Deref;
use std::time::Duration;

use engine::error::JobError;
use engine::ranged::Reader;
use engine::raw::{NO_PREVIEW, NOT_RAW, embedded_jpeg, extract, with_orientation};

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
