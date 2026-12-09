#[path = "support/ranges.rs"]
mod ranges;
mod support;

use std::path::PathBuf;
use std::time::{Duration, Instant};

use engine::download::Pacing;
use engine::error::JobError;
use engine::ranged::{PAST_END, Reader};
use ranges::{Ranges, asked};
use tokio_util::sync::CancellationToken;
use url::Url;
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

/// Bytes `i % 251`, so that no two blocks look alike.
fn pattern(n: usize) -> Vec<u8> {
    (0..n).map(|i| (i % 251) as u8).collect()
}

/// A plain file of `bytes` in a folder of its own, which goes with the
/// `TempDir`.
fn temp_file(bytes: &[u8]) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("original.nef");
    std::fs::write(&file, bytes).unwrap();
    (dir, file)
}

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

/// Thirty seconds without a byte, so a loaded machine never makes a slow
/// answer another try.
fn pacing() -> Pacing {
    Pacing {
        retry_unit: ms(5),
        idle_limit: Duration::from_secs(30),
    }
}

async fn serve(answer: impl Respond + 'static) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(answer)
        .mount(&server)
        .await;
    server
}

/// The bucket's address, which holds a secret.
fn url(server: &MockServer) -> Url {
    Url::parse(&format!("{}/bucket/original?sig=SECRET_SIG", server.uri())).unwrap()
}

async fn gets(server: &MockServer) -> Vec<Request> {
    server
        .received_requests()
        .await
        .unwrap()
        .into_iter()
        .filter(|r| r.method.as_str() == "GET")
        .collect()
}

fn no_secret(error: &JobError) {
    let said = error.to_string();
    assert!(
        !said.contains("SECRET_SIG") && !said.contains("127.0.0.1"),
        "{said}"
    );
}

#[tokio::test]
async fn a_file_is_read_in_place_at_its_offsets() {
    let bytes = pattern(300_000);
    let (_dir, file) = temp_file(&bytes);
    let reader = Reader::file(file, 300_000);
    assert_eq!(reader.size(), 300_000);
    assert_eq!(
        reader.read(70_000, 10).await.unwrap(),
        bytes[70_000..70_010]
    );
    assert_eq!(reader.read(299_996, 4).await.unwrap(), bytes[299_996..]);
    assert_eq!(reader.read(0, 300_000).await.unwrap(), bytes);
    assert!(
        matches!(reader.read(299_996, 5).await, Err(JobError::Unsupported(d)) if d == PAST_END)
    );
}

#[tokio::test]
async fn a_file_that_is_gone_is_a_failed_download() {
    let dir = tempfile::tempdir().unwrap();
    let reader = Reader::file(dir.path().join("gone.nef"), 1000);
    let error = reader.read(0, 10).await.unwrap_err();
    assert!(
        matches!(&error, JobError::Download(d) if d.starts_with("the original cannot be read on the drive")),
        "{error:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_address_is_read_by_ranges_and_small_reads_share_a_block() {
    let bytes = pattern(300_000);
    let server = serve(Ranges::new(bytes.clone())).await;
    let reader =
        Reader::address(url(&server), 300_000, pacing(), CancellationToken::new()).unwrap();
    assert_eq!(reader.size(), 300_000);
    assert_eq!(reader.read(0, 16).await.unwrap(), bytes[..16]);
    assert_eq!(reader.read(100, 16).await.unwrap(), bytes[100..116]);
    assert_eq!(
        reader.read(150_000, 100_000).await.unwrap(),
        bytes[150_000..250_000]
    );
    assert_eq!(
        asked(&gets(&server).await),
        ["bytes=0-65535", "bytes=150000-249999"]
    );
    assert!(
        !gets(&server).await[0].headers.contains_key("authorization"),
        "a signed address carries nothing of the server's"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_small_read_across_two_blocks_fetches_both_and_the_last_is_cut_at_the_end() {
    let bytes = pattern(150_000);
    let server = serve(Ranges::new(bytes.clone())).await;
    let reader =
        Reader::address(url(&server), 150_000, pacing(), CancellationToken::new()).unwrap();
    assert_eq!(
        reader.read(65_530, 12).await.unwrap(),
        bytes[65_530..65_542]
    );
    assert_eq!(reader.read(149_990, 10).await.unwrap(), bytes[149_990..]);
    assert_eq!(
        reader.read(65_536, 10).await.unwrap(),
        bytes[65_536..65_546]
    );
    assert!(
        matches!(reader.read(149_990, 11).await, Err(JobError::Unsupported(d)) if d == PAST_END)
    );
    assert_eq!(
        asked(&gets(&server).await),
        ["bytes=0-65535", "bytes=65536-131071", "bytes=131072-149999"]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_storage_that_ignores_ranges_is_a_failed_download() {
    let server = serve(Ranges {
        whole: true,
        ..Ranges::new(pattern(1000))
    })
    .await;
    let reader = Reader::address(url(&server), 1000, pacing(), CancellationToken::new()).unwrap();
    assert!(
        matches!(reader.read(0, 10).await, Err(JobError::Download(d)) if d == "the storage does not answer ranges")
    );
    assert_eq!(gets(&server).await.len(), 1, "a 200 is not tried again");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_range_of_the_wrong_length_is_not_taken() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(206).set_body_bytes(vec![0u8; 5]))
        .mount(&server)
        .await;
    let reader = Reader::address(url(&server), 1000, pacing(), CancellationToken::new()).unwrap();
    let error = reader.read(0, 10).await.unwrap_err();
    assert!(
        matches!(&error, JobError::Download(d) if d == "the download stopped after 5 of 1000 bytes"),
        "{error:?}"
    );
    no_secret(&error);
    assert_eq!(gets(&server).await.len(), 3);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_range_is_tried_three_times() {
    let bytes = pattern(1000);
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(500))
        .up_to_n_times(2)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .respond_with(Ranges::new(bytes.clone()))
        .mount(&server)
        .await;
    let reader = Reader::address(url(&server), 1000, pacing(), CancellationToken::new()).unwrap();
    assert_eq!(reader.read(0, 10).await.unwrap(), bytes[..10]);
    assert_eq!(gets(&server).await.len(), 3);

    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&server)
        .await;
    let reader = Reader::address(url(&server), 1000, pacing(), CancellationToken::new()).unwrap();
    let error = reader.read(0, 10).await.unwrap_err();
    assert!(
        matches!(&error, JobError::Download(d) if d == "the storage answered 500"),
        "{error:?}"
    );
    no_secret(&error);
    assert_eq!(gets(&server).await.len(), 3);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cancel_during_a_ranged_read_stops_it() {
    let _alone = support::alone().await;
    let server = serve(Ranges {
        delay: Some(Duration::from_secs(30)),
        ..Ranges::new(pattern(1000))
    })
    .await;
    let cancel = CancellationToken::new();
    let reader = Reader::address(
        url(&server),
        1000,
        Pacing {
            retry_unit: ms(5),
            idle_limit: Duration::from_secs(60),
        },
        cancel.clone(),
    )
    .unwrap();
    let fire = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(ms(100)).await;
        fire.cancel()
    });
    let started = Instant::now();
    assert!(matches!(reader.read(0, 10).await, Err(JobError::Cancelled)));
    assert!(started.elapsed() < Duration::from_secs(1));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cancelled_reader_reads_nothing() {
    let server = serve(Ranges::new(pattern(1000))).await;
    let cancel = CancellationToken::new();
    cancel.cancel();
    let reader = Reader::address(url(&server), 1000, pacing(), cancel).unwrap();
    assert!(matches!(reader.read(0, 10).await, Err(JobError::Cancelled)));
    assert!(gets(&server).await.is_empty());
}
