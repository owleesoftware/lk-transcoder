use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use engine::api::{Asset, Client, Credentials, Job, Kind};
use engine::cache::Cache;
use engine::download::{Pacing, fetch_original_with};
use engine::error::JobError;
use engine::host::Host;
use serde_json::json;
use tokio_util::sync::CancellationToken;
use url::Url;
use uuid::Uuid;
use wiremock::matchers::{header_exists, method, path};
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

const KEY: &str = "lk_secret_key_value";

struct FakeHost {
    free: u64,
    awake: Mutex<Vec<bool>>,
}

impl FakeHost {
    fn with_free(free: u64) -> FakeHost {
        FakeHost {
            free,
            awake: Mutex::new(Vec::new()),
        }
    }
}

impl Host for FakeHost {
    fn free_space(&self, _dir: &Path) -> std::io::Result<u64> {
        Ok(self.free)
    }
    fn keep_awake(&self, on: bool) {
        self.awake.lock().unwrap().push(on);
    }
}

fn pacing() -> Pacing {
    Pacing {
        retry_unit: Duration::from_millis(5),
        idle_limit: Duration::from_millis(500),
    }
}

fn job(size: u64) -> Job {
    Job {
        id: Uuid::from_u128(100),
        kind: Kind::Image,
        recipe_name: "web".into(),
        settings: json!({}),
        asset: Asset {
            id: Uuid::from_u128(200),
            name: "a.jpg".into(),
            size,
            content_type: "image/jpeg".into(),
            object_id: Uuid::from_u128(300),
        },
    }
}

struct World {
    server: MockServer,
    client: Client,
    cache: Cache,
    _dir: tempfile::TempDir,
    data: PathBuf,
}

async fn world() -> World {
    let server = MockServer::start().await;
    let client = Client::with_timeout(
        Credentials {
            server: Url::parse(&server.uri()).unwrap(),
            key: KEY.into(),
            account: "ana".into(),
        },
        Duration::from_secs(2),
    );
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().to_path_buf();
    World {
        server,
        client,
        cache: Cache::open(&data).unwrap(),
        _dir: dir,
        data,
    }
}

impl World {
    /// `source` answers with the bucket's own address, which holds a secret.
    async fn source_ok(&self, size: u64) {
        self.source_at(
            &format!("{}/bucket/original?sig=SECRET_SIG", self.server.uri()),
            size,
        )
        .await;
    }

    async fn source_at(&self, url: &str, size: u64) {
        Mock::given(method("POST"))
            .and(path(format!(
                "/library/transcoder/jobs/{}/source",
                Uuid::from_u128(100)
            )))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "url": url,
                "objectId": Uuid::from_u128(300),
                "size": size,
            })))
            .mount(&self.server)
            .await;
    }

    async fn calls(&self, route: &str) -> usize {
        self.server
            .received_requests()
            .await
            .unwrap()
            .iter()
            .filter(|r| r.url.path().ends_with(route))
            .count()
    }

    async fn fetch(&self, host: &FakeHost, size: u64) -> Result<PathBuf, JobError> {
        let cancel = CancellationToken::new();
        fetch_original_with(
            &self.client,
            &self.cache,
            host,
            &job(size),
            &|_| {},
            &cancel,
            &pacing(),
        )
        .await
    }

    fn parts_left(&self) -> usize {
        std::fs::read_dir(self.data.join("originals"))
            .unwrap()
            .filter(|e| {
                e.as_ref()
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .ends_with(".part")
            })
            .count()
    }
}

fn body(size: usize) -> Vec<u8> {
    (0..size).map(|i| (i % 251) as u8).collect()
}

#[tokio::test]
async fn download_then_cache_hit() {
    let w = world().await;
    let bytes = body(4096);
    w.source_ok(4096).await;
    Mock::given(method("GET"))
        .and(path("/bucket/original"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(bytes.clone()))
        .mount(&w.server)
        .await;
    let host = FakeHost::with_free(1 << 30);

    let got = w.fetch(&host, 4096).await.unwrap();
    assert_eq!(std::fs::read(&got).unwrap(), bytes);
    assert_eq!(w.calls("/source").await, 1);
    assert_eq!(w.calls("/bucket/original").await, 1);

    let again = w.fetch(&host, 4096).await.unwrap();
    assert_eq!(again, got);
    assert_eq!(w.calls("/source").await, 1);
    assert_eq!(w.calls("/bucket/original").await, 1);

    let requests = w.server.received_requests().await.unwrap();
    let get = requests
        .iter()
        .find(|r| r.method.as_str() == "GET")
        .unwrap();
    assert!(!get.headers.contains_key("authorization"));
    assert!(get.headers.contains_key("user-agent"));
}

#[tokio::test]
async fn progress_follows_the_bytes() {
    let w = world().await;
    w.source_ok(4096).await;
    Mock::given(method("GET"))
        .and(path("/bucket/original"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(body(4096)))
        .mount(&w.server)
        .await;
    let seen = Mutex::new(Vec::new());
    let cancel = CancellationToken::new();
    fetch_original_with(
        &w.client,
        &w.cache,
        &FakeHost::with_free(1 << 30),
        &job(4096),
        &|p| seen.lock().unwrap().push(p),
        &cancel,
        &pacing(),
    )
    .await
    .unwrap();
    let seen = seen.into_inner().unwrap();
    assert_eq!(*seen.last().unwrap(), 1.0);
    assert!(seen.windows(2).all(|p| p[0] <= p[1]));
    assert!(seen.iter().all(|p| (0.0..=1.0).contains(p)));

    let hit = Mutex::new(Vec::new());
    fetch_original_with(
        &w.client,
        &w.cache,
        &FakeHost::with_free(0),
        &job(4096),
        &|p| hit.lock().unwrap().push(p),
        &cancel,
        &pacing(),
    )
    .await
    .unwrap();
    assert_eq!(hit.into_inner().unwrap(), vec![1.0]);
}

/// Answers with a whole body, or with half of it cut off, by the call's number.
struct Flaky {
    calls: AtomicUsize,
    whole_from: usize,
    bytes: Vec<u8>,
}

impl Respond for Flaky {
    fn respond(&self, _: &Request) -> ResponseTemplate {
        let n = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
        if n >= self.whole_from {
            ResponseTemplate::new(200).set_body_bytes(self.bytes.clone())
        } else {
            // Content-Length says all, the body is half: the connection closes short.
            ResponseTemplate::new(200)
                .insert_header("content-length", self.bytes.len().to_string().as_str())
                .set_body_bytes(self.bytes[..self.bytes.len() / 2].to_vec())
        }
    }
}

#[tokio::test]
async fn interrupted_download_is_not_cached() {
    let w = world().await;
    let bytes = body(1024);
    w.source_ok(1024).await;
    Mock::given(method("GET"))
        .and(path("/bucket/original"))
        .respond_with(Flaky {
            calls: AtomicUsize::new(0),
            whole_from: 99,
            bytes: bytes.clone(),
        })
        .mount(&w.server)
        .await;
    let host = FakeHost::with_free(1 << 30);

    let err = w.fetch(&host, 1024).await.unwrap_err();
    let JobError::Download(detail) = err else {
        panic!("expected Download, got {err:?}")
    };
    assert!(!detail.contains("SECRET_SIG"));
    assert!(!detail.contains("127.0.0.1"));
    assert!(!detail.contains("http"));
    assert_eq!(w.calls("/source").await, 3);
    assert_eq!(w.calls("/bucket/original").await, 3);
    assert_eq!(
        w.cache
            .get(Uuid::from_u128(300), 1024, std::time::SystemTime::now()),
        None
    );
    assert_eq!(w.parts_left(), 0);
    assert_eq!(w.cache.bytes(), 0);
}

#[tokio::test]
async fn whole_on_the_third_try() {
    let w = world().await;
    let bytes = body(1024);
    w.source_ok(1024).await;
    Mock::given(method("GET"))
        .and(path("/bucket/original"))
        .respond_with(Flaky {
            calls: AtomicUsize::new(0),
            whole_from: 3,
            bytes: bytes.clone(),
        })
        .mount(&w.server)
        .await;
    let got = w.fetch(&FakeHost::with_free(1 << 30), 1024).await.unwrap();
    assert_eq!(std::fs::read(got).unwrap(), bytes);
    assert_eq!(w.calls("/source").await, 3);
    assert_eq!(w.parts_left(), 0);
}

#[tokio::test]
async fn a_wrong_size_never_fills_the_disk() {
    let w = world().await;
    w.source_ok(1000).await;
    Mock::given(method("GET"))
        .and(path("/bucket/original"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(body(5000)))
        .mount(&w.server)
        .await;
    let err = w
        .fetch(&FakeHost::with_free(1 << 30), 1000)
        .await
        .unwrap_err();
    assert!(matches!(err, JobError::Download(_)), "{err:?}");
    assert_eq!(w.parts_left(), 0);
    assert_eq!(w.cache.bytes(), 0);
}

#[tokio::test]
async fn the_storage_refusing_is_said_without_the_address() {
    let w = world().await;
    w.source_ok(10).await;
    Mock::given(method("GET"))
        .and(path("/bucket/original"))
        .respond_with(ResponseTemplate::new(403))
        .mount(&w.server)
        .await;
    let err = w
        .fetch(&FakeHost::with_free(1 << 30), 10)
        .await
        .unwrap_err();
    let JobError::Download(detail) = err else {
        panic!("expected Download")
    };
    assert_eq!(detail, "the storage answered 403");
}

#[tokio::test]
async fn disagreeing_sizes_fail_the_try() {
    let w = world().await;
    w.source_ok(11).await;
    Mock::given(method("GET"))
        .and(path("/bucket/original"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(body(10)))
        .mount(&w.server)
        .await;
    let err = w
        .fetch(&FakeHost::with_free(1 << 30), 10)
        .await
        .unwrap_err();
    assert!(matches!(err, JobError::Download(_)), "{err:?}");
    assert_eq!(w.calls("/bucket/original").await, 0);
}

#[tokio::test]
async fn no_space_before_any_download() {
    let w = world().await;
    w.source_ok(1000).await;
    let err = w.fetch(&FakeHost::with_free(1999), 1000).await.unwrap_err();
    let JobError::NoSpace(detail) = err else {
        panic!("expected NoSpace")
    };
    assert_eq!(detail, "needs 2000 bytes free, has 1999");
    // The source is asked first (an original on a drive needs no room); the
    // bucket never.
    assert_eq!(w.calls("/bucket/original").await, 0);

    // Exactly twice is enough.
    Mock::given(method("GET"))
        .and(path("/bucket/original"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(body(1000)))
        .mount(&w.server)
        .await;
    w.fetch(&FakeHost::with_free(2000), 1000).await.unwrap();
}

#[tokio::test]
async fn download_follows_the_servers_answers() {
    for (status, expect) in [(404u16, "gone"), (401, "unauthorized"), (403, "refused")] {
        let w = world().await;
        Mock::given(method("POST"))
            .and(header_exists("authorization"))
            .respond_with(
                ResponseTemplate::new(status).set_body_json(json!({ "error": "job_not_ready" })),
            )
            .mount(&w.server)
            .await;
        let err = w
            .fetch(&FakeHost::with_free(1 << 30), 10)
            .await
            .unwrap_err();
        match (expect, err) {
            ("gone", JobError::Gone) | ("unauthorized", JobError::Unauthorized) => {}
            // A refusal of `source` does not fail the job on the server: the app reports it.
            ("refused", JobError::Download(code)) => assert_eq!(code, "job_not_ready"),
            (_, other) => panic!("{status} gave {other:?}"),
        }
        assert_eq!(w.calls("/source").await, 1, "{status}");
    }
}

#[tokio::test]
async fn an_unreachable_server_is_tried_three_times() {
    let w = world().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(503))
        .mount(&w.server)
        .await;
    let err = w
        .fetch(&FakeHost::with_free(1 << 30), 10)
        .await
        .unwrap_err();
    assert!(matches!(err, JobError::Download(_)), "{err:?}");
    assert_eq!(w.calls("/source").await, 3);
}

#[tokio::test]
async fn a_cancel_before_anything_is_cancelled() {
    let w = world().await;
    let cancel = CancellationToken::new();
    cancel.cancel();
    let err = fetch_original_with(
        &w.client,
        &w.cache,
        &FakeHost::with_free(1 << 30),
        &job(10),
        &|_| {},
        &cancel,
        &pacing(),
    )
    .await
    .unwrap_err();
    assert!(matches!(err, JobError::Cancelled));
    assert!(w.server.received_requests().await.unwrap().is_empty());
}

/// A bucket that sends the headers and the first half of the body, then holds the socket open.
/// Answers its address and the count of connections it took.
async fn stalling_bucket(size: usize) -> (String, std::sync::Arc<AtomicUsize>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!(
        "http://{}/original?sig=SECRET_SIG",
        listener.local_addr().unwrap()
    );
    let connections = std::sync::Arc::new(AtomicUsize::new(0));
    let count = connections.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            count.fetch_add(1, Ordering::SeqCst);
            tokio::spawn(async move {
                let mut seen = Vec::new();
                let mut buffer = [0u8; 1024];
                while !seen.windows(4).any(|w| w == b"\r\n\r\n") {
                    match socket.read(&mut buffer).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => seen.extend_from_slice(&buffer[..n]),
                    }
                }
                let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {size}\r\n\r\n");
                let _ = socket.write_all(head.as_bytes()).await;
                let _ = socket.write_all(&body(size / 2)).await;
                tokio::time::sleep(Duration::from_secs(60)).await;
            });
        }
    });
    (address, connections)
}

#[tokio::test]
async fn a_cancel_during_the_transfer_leaves_nothing() {
    let w = world().await;
    let (address, connections) = stalling_bucket(1024).await;
    w.source_at(&address, 1024).await;
    let cancel = CancellationToken::new();
    // Every wait is long: only the cancel can end the call within the bound.
    let long = Pacing {
        retry_unit: Duration::from_secs(30),
        idle_limit: Duration::from_secs(60),
    };
    let part = w.cache.part_path(Uuid::from_u128(300));
    let trigger = cancel.clone();
    let watcher = tokio::spawn(async move {
        let started = std::time::Instant::now();
        loop {
            let len = std::fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
            if len > 0 {
                trigger.cancel();
                return len;
            }
            assert!(
                started.elapsed() < Duration::from_secs(10),
                "no byte written"
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    });
    let host = FakeHost::with_free(1 << 30);
    let the_job = job(1024);
    let no_progress = |_: f32| {};
    let started = std::time::Instant::now();
    let call = fetch_original_with(
        &w.client,
        &w.cache,
        &host,
        &the_job,
        &no_progress,
        &cancel,
        &long,
    );
    let err = tokio::time::timeout(Duration::from_secs(3), call)
        .await
        .expect("the cancel ends the call at once")
        .unwrap_err();
    assert!(matches!(err, JobError::Cancelled), "{err:?}");
    assert!(started.elapsed() < Duration::from_secs(3));
    assert!(watcher.await.unwrap() > 0, "bytes were written first");
    assert_eq!(connections.load(Ordering::SeqCst), 1);
    assert_eq!(w.parts_left(), 0);
    assert_eq!(w.cache.bytes(), 0);
    assert!(
        !w.data
            .join("originals")
            .join(Uuid::from_u128(300).to_string())
            .exists()
    );
}

#[tokio::test]
async fn a_stalled_body_is_given_up() {
    let w = world().await;
    let (address, connections) = stalling_bucket(1024).await;
    w.source_at(&address, 1024).await;
    let err = w
        .fetch(&FakeHost::with_free(1 << 30), 1024)
        .await
        .unwrap_err();
    let JobError::Download(detail) = err else {
        panic!("expected Download, got {err:?}")
    };
    assert!(detail.contains("no byte"), "{detail}");
    assert!(!detail.contains("SECRET_SIG"));
    assert_eq!(connections.load(Ordering::SeqCst), 3);
    assert_eq!(w.calls("/source").await, 3);
    assert_eq!(w.parts_left(), 0);
    assert_eq!(w.cache.bytes(), 0);
}

#[tokio::test]
async fn a_silent_bucket_is_given_up() {
    let w = world().await;
    w.source_ok(1024).await;
    Mock::given(method("GET"))
        .and(path("/bucket/original"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_bytes(body(1024))
                .set_delay(Duration::from_secs(5)),
        )
        .mount(&w.server)
        .await;
    let err = w
        .fetch(&FakeHost::with_free(1 << 30), 1024)
        .await
        .unwrap_err();
    let JobError::Download(detail) = err else {
        panic!("expected Download")
    };
    assert!(detail.contains("no byte"), "{detail}");
    assert_eq!(w.parts_left(), 0);
}

/// Answers `status` after telling that the request came.
struct Signals {
    status: u16,
    seen: std::sync::Arc<tokio::sync::Notify>,
}

impl Respond for Signals {
    fn respond(&self, _: &Request) -> ResponseTemplate {
        self.seen.notify_one();
        ResponseTemplate::new(self.status).set_delay(if self.status == 200 {
            Duration::from_secs(60)
        } else {
            Duration::ZERO
        })
    }
}

#[tokio::test]
async fn a_cancel_inside_source_calls_no_bucket() {
    let w = world().await;
    let seen = std::sync::Arc::new(tokio::sync::Notify::new());
    Mock::given(method("POST"))
        .respond_with(Signals {
            status: 200,
            seen: seen.clone(),
        })
        .mount(&w.server)
        .await;
    // The client's own limit and the waits are far longer than the bound.
    let client = Client::with_timeout(
        Credentials {
            server: Url::parse(&w.server.uri()).unwrap(),
            key: KEY.into(),
            account: "ana".into(),
        },
        Duration::from_secs(60),
    );
    let cancel = CancellationToken::new();
    let trigger = cancel.clone();
    tokio::spawn(async move {
        seen.notified().await;
        trigger.cancel();
    });
    let long = Pacing {
        retry_unit: Duration::from_secs(30),
        idle_limit: Duration::from_secs(60),
    };
    let host = FakeHost::with_free(1 << 30);
    let the_job = job(10);
    let no_progress = |_: f32| {};
    let call = fetch_original_with(
        &client,
        &w.cache,
        &host,
        &the_job,
        &no_progress,
        &cancel,
        &long,
    );
    let err = tokio::time::timeout(Duration::from_secs(3), call)
        .await
        .expect("the cancel ends the call at once")
        .unwrap_err();
    assert!(matches!(err, JobError::Cancelled), "{err:?}");
    assert_eq!(w.calls("/source").await, 1);
    assert_eq!(w.calls("/bucket/original").await, 0);
}

#[tokio::test]
async fn a_cancel_between_tries_stops_the_wait() {
    let w = world().await;
    w.source_ok(10).await;
    let seen = std::sync::Arc::new(tokio::sync::Notify::new());
    Mock::given(method("GET"))
        .and(path("/bucket/original"))
        .respond_with(Signals {
            status: 500,
            seen: seen.clone(),
        })
        .mount(&w.server)
        .await;
    let cancel = CancellationToken::new();
    let trigger = cancel.clone();
    tokio::spawn(async move {
        // The bucket has answered; a moment later the first try is over and the wait is on.
        seen.notified().await;
        tokio::time::sleep(Duration::from_millis(250)).await;
        trigger.cancel();
    });
    let long = Pacing {
        retry_unit: Duration::from_secs(30),
        idle_limit: Duration::from_secs(60),
    };
    let host = FakeHost::with_free(1 << 30);
    let the_job = job(10);
    let no_progress = |_: f32| {};
    let call = fetch_original_with(
        &w.client,
        &w.cache,
        &host,
        &the_job,
        &no_progress,
        &cancel,
        &long,
    );
    let err = tokio::time::timeout(Duration::from_secs(3), call)
        .await
        .expect("the cancel ends the wait at once")
        .unwrap_err();
    assert!(matches!(err, JobError::Cancelled), "{err:?}");
    assert_eq!(w.calls("/source").await, 1);
    assert_eq!(w.calls("/bucket/original").await, 1);
    assert_eq!(w.parts_left(), 0);
}

#[tokio::test]
async fn a_plain_http_address_is_never_requested() {
    let w = world().await;
    w.source_at("http://198.51.100.7/original?sig=SECRET_SIG", 10)
        .await;
    let err = w
        .fetch(&FakeHost::with_free(1 << 30), 10)
        .await
        .unwrap_err();
    let JobError::Download(detail) = err else {
        panic!("expected Download, got {err:?}")
    };
    assert_eq!(detail, "the storage's address is not secure");
    assert_eq!(w.calls("/source").await, 3);
    assert_eq!(w.parts_left(), 0);
}

impl World {
    /// `source` answers an original kept on a drive at `path`.
    async fn source_drive(&self, file: &Path, size: u64) {
        Mock::given(method("POST"))
            .and(path(format!(
                "/library/transcoder/jobs/{}/source",
                Uuid::from_u128(100)
            )))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "drive": { "path": file.to_string_lossy() },
                "objectId": Uuid::from_u128(300),
                "size": size,
            })))
            .mount(&self.server)
            .await;
    }

    fn cached(&self) -> usize {
        std::fs::read_dir(self.data.join("originals"))
            .unwrap()
            .count()
    }
}

#[tokio::test]
async fn an_original_on_a_drive_is_read_in_place() {
    let w = world().await;
    let store = tempfile::tempdir().unwrap();
    let file = store.path().join(Uuid::from_u128(300).to_string());
    std::fs::write(&file, body(1000)).unwrap();
    w.source_drive(&file, 1000).await;
    let seen = Mutex::new(Vec::new());
    let cancel = CancellationToken::new();
    // No room is needed: nothing is copied.
    let got = fetch_original_with(
        &w.client,
        &w.cache,
        &FakeHost::with_free(0),
        &job(1000),
        &|f| seen.lock().unwrap().push(f),
        &cancel,
        &pacing(),
    )
    .await
    .unwrap();
    assert_eq!(got, file);
    assert_eq!(w.cached(), 0);
    assert_eq!(*seen.lock().unwrap(), vec![1.0]);
    assert_eq!(std::fs::read(&file).unwrap(), body(1000));
}

#[tokio::test]
async fn an_original_on_a_drive_of_another_size_fails_saying_so() {
    let w = world().await;
    let store = tempfile::tempdir().unwrap();
    let file = store.path().join("blob");
    std::fs::write(&file, body(999)).unwrap();
    w.source_drive(&file, 1000).await;
    let err = w
        .fetch(&FakeHost::with_free(1 << 30), 1000)
        .await
        .unwrap_err();
    let JobError::Download(detail) = err else {
        panic!("expected Download, got {err:?}")
    };
    assert_eq!(detail, "the original on the drive has 999 bytes, not 1000");
    assert_eq!(w.calls("/source").await, 3);
    assert!(
        file.exists(),
        "the original on the drive must never be removed"
    );
    assert_eq!(w.cached(), 0);
}

#[tokio::test]
async fn an_original_on_a_drive_that_cannot_be_read_names_the_reason() {
    let w = world().await;
    let store = tempfile::tempdir().unwrap();
    w.source_drive(&store.path().join("missing"), 10).await;
    let err = w
        .fetch(&FakeHost::with_free(1 << 30), 10)
        .await
        .unwrap_err();
    let JobError::Download(detail) = err else {
        panic!("expected Download, got {err:?}")
    };
    assert!(
        detail.starts_with("the original cannot be read on the drive: "),
        "{detail}"
    );
}

#[tokio::test]
async fn a_drive_source_that_is_a_folder_is_refused() {
    let w = world().await;
    let store = tempfile::tempdir().unwrap();
    w.source_drive(store.path(), 10).await;
    let err = w
        .fetch(&FakeHost::with_free(1 << 30), 10)
        .await
        .unwrap_err();
    assert!(
        matches!(&err, JobError::Download(d) if d == "the original on the drive is not a file"),
        "{err:?}"
    );
    assert!(store.path().exists());
}
