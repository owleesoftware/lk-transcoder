use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use engine::api::{Client, Credentials};
use engine::download::Pacing;
use engine::error::JobError;
use engine::image::Made;
use engine::job::Waits;
use engine::upload::send_result_with;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use url::Url;
use uuid::Uuid;
use wiremock::matchers::{method, path, path_regex};
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

const KEY: &str = "lk_secret_key_value";
const JOB: u128 = 100;

fn waits() -> Waits {
    Waits {
        server_unit: Duration::from_millis(5),
        transfer: Pacing {
            retry_unit: Duration::from_millis(5),
            idle_limit: Duration::from_millis(500),
        },
    }
}

fn route(action: &str) -> String {
    format!("/library/transcoder/jobs/{}/{action}", Uuid::from_u128(JOB))
}

fn bytes(size: usize) -> Vec<u8> {
    (0..size).map(|i| (i % 251) as u8).collect()
}

struct World {
    server: MockServer,
    client: Client,
    dir: tempfile::TempDir,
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
    World {
        server,
        client,
        dir: tempfile::tempdir().unwrap(),
    }
}

impl World {
    /// A result of `size` bytes on the disk.
    fn made(&self, size: usize) -> Made {
        let path: PathBuf = self.dir.path().join("out.webp");
        std::fs::write(&path, bytes(size)).unwrap();
        Made {
            path,
            size: size as u64,
            content_type: "image/webp",
            width: 800,
            height: 600,
            encoder: None,
        }
    }

    async fn answer(&self, action: &str, status: u16, body: Value) {
        Mock::given(method("POST"))
            .and(path(route(action)))
            .respond_with(ResponseTemplate::new(status).set_body_json(body))
            .mount(&self.server)
            .await;
    }

    /// `output` answers a single upload to the bucket's own address, which holds a secret.
    async fn single_plan(&self) {
        self.answer(
            "output",
            200,
            json!({ "upload": {
                "url": format!("{}/bucket/result?sig=SECRET_SIG", self.server.uri()),
                "headers": { "Content-Type": "image/webp", "If-None-Match": "*" },
                "partBytes": 0,
                "parts": 0,
            }}),
        )
        .await;
    }

    async fn parts_plan(&self, part_bytes: u64, parts: u32) {
        self.answer(
            "output",
            200,
            json!({ "upload": {
                "url": null, "headers": null, "partBytes": part_bytes, "parts": parts,
            }}),
        )
        .await;
        Mock::given(method("POST"))
            .and(path(route("parts")))
            .respond_with(Addresses(self.server.uri()))
            .mount(&self.server)
            .await;
        Mock::given(method("PUT"))
            .and(path_regex("^/bucket/part/[0-9]+$"))
            .respond_with(Tagged)
            .mount(&self.server)
            .await;
    }

    async fn requests(&self, verb: &str, prefix: &str) -> Vec<Request> {
        self.server
            .received_requests()
            .await
            .unwrap()
            .into_iter()
            .filter(|r| r.method.as_str() == verb && r.url.path().starts_with(prefix))
            .collect()
    }

    async fn send(&self, made: &Made) -> Result<(), JobError> {
        let cancel = CancellationToken::new();
        send_result_with(
            &self.client,
            Uuid::from_u128(JOB),
            made,
            &|_| {},
            &cancel,
            &waits(),
        )
        .await
    }
}

/// `parts` answers an address for each number asked.
struct Addresses(String);

impl Respond for Addresses {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        let body: Value = serde_json::from_slice(&request.body).unwrap();
        let parts: Vec<Value> = body["numbers"]
            .as_array()
            .unwrap()
            .iter()
            .map(|n| json!({ "number": n, "url": format!("{}/bucket/part/{n}?sig=SECRET_SIG", self.0) }))
            .collect();
        ResponseTemplate::new(200).set_body_json(json!({ "parts": parts }))
    }
}

/// The bucket answers each part with an `ETag` in quotes, as R2 writes it.
struct Tagged;

impl Respond for Tagged {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        let n = request.url.path().rsplit('/').next().unwrap().to_owned();
        ResponseTemplate::new(200).insert_header("ETag", format!("\"etag-{n}\"").as_str())
    }
}

fn body_of(request: &Request) -> Value {
    serde_json::from_slice(&request.body).unwrap()
}

#[tokio::test]
async fn single_upload() {
    for bucket in [200, 412] {
        let w = world().await;
        w.single_plan().await;
        Mock::given(method("PUT"))
            .and(path("/bucket/result"))
            .respond_with(ResponseTemplate::new(bucket))
            .mount(&w.server)
            .await;
        w.answer("done", 200, json!({ "variant": {} })).await;
        let made = w.made(3000);
        w.send(&made)
            .await
            .unwrap_or_else(|e| panic!("{bucket}: {e:?}"));

        let output = w.requests("POST", &route("output")).await;
        assert_eq!(output.len(), 1);
        assert_eq!(
            body_of(&output[0]),
            json!({ "size": 3000, "contentType": "image/webp", "width": 800, "height": 600 })
        );
        let puts = w.requests("PUT", "/bucket").await;
        assert_eq!(puts.len(), 1, "{bucket}");
        let put = &puts[0];
        assert_eq!(put.url.query(), Some("sig=SECRET_SIG"));
        assert_eq!(put.headers.get("content-type").unwrap(), "image/webp");
        assert_eq!(put.headers.get("if-none-match").unwrap(), "*");
        assert_eq!(put.headers.get("content-length").unwrap(), "3000");
        assert!(
            put.headers.get("authorization").is_none(),
            "no key to a bucket"
        );
        assert_eq!(put.body, bytes(3000));
        let done = w.requests("POST", &route("done")).await;
        assert_eq!(done.len(), 1, "{bucket}");
        assert_eq!(body_of(&done[0]), json!({}));
    }
}

#[tokio::test]
async fn upload_in_parts() {
    let w = world().await;
    w.parts_plan(1000, 3).await;
    w.answer("done", 200, json!({ "variant": {} })).await;
    let made = w.made(2500);
    w.send(&made).await.unwrap();

    let asked = w.requests("POST", &route("parts")).await;
    assert_eq!(asked.len(), 1);
    assert_eq!(body_of(&asked[0]), json!({ "numbers": [1, 2, 3] }));
    let puts = w.requests("PUT", "/bucket/part/").await;
    assert_eq!(puts.len(), 3);
    let all = bytes(2500);
    for (i, (put, range)) in puts
        .iter()
        .zip([0..1000, 1000..2000, 2000..2500])
        .enumerate()
    {
        assert_eq!(put.url.path(), format!("/bucket/part/{}", i + 1));
        assert_eq!(
            put.headers.get("content-length").unwrap(),
            range.len().to_string().as_str()
        );
        assert!(put.headers.get("authorization").is_none());
        assert_eq!(put.body, all[range]);
    }
    let done = w.requests("POST", &route("done")).await;
    assert_eq!(done.len(), 1);
    assert_eq!(
        body_of(&done[0]),
        json!({ "parts": [
            { "number": 1, "etag": "\"etag-1\"" },
            { "number": 2, "etag": "\"etag-2\"" },
            { "number": 3, "etag": "\"etag-3\"" },
        ]})
    );
}

#[tokio::test]
async fn parts_are_asked_ten_at_a_time() {
    // An address is signed for an hour: each is asked only shortly before
    // its part is sent.
    let w = world().await;
    w.parts_plan(4, 250).await;
    w.answer("done", 200, json!({ "variant": {} })).await;
    let made = w.made(998);
    w.send(&made).await.unwrap();

    let asked = w.requests("POST", &route("parts")).await;
    let numbers: Vec<Vec<u64>> = asked
        .iter()
        .map(|r| {
            body_of(r)["numbers"]
                .as_array()
                .unwrap()
                .iter()
                .map(|n| n.as_u64().unwrap())
                .collect()
        })
        .collect();
    assert_eq!(numbers.len(), 25);
    for (i, batch) in numbers.iter().enumerate() {
        let first = 10 * i as u64 + 1;
        assert_eq!(batch, &(first..first + 10).collect::<Vec<_>>());
    }
    let puts = w.requests("PUT", "/bucket/part/").await;
    assert_eq!(puts.len(), 250);
    assert_eq!(puts[249].body.len(), 2, "the last part is what is left");
    let done = body_of(&w.requests("POST", &route("done")).await[0]);
    let sent = done["parts"].as_array().unwrap();
    assert_eq!(sent.len(), 250);
    assert_eq!(sent[249], json!({ "number": 250, "etag": "\"etag-250\"" }));
}

/// `parts` answers each number with an address of its own generation: the
/// first time a number is asked `sig=FIRST`, every later time `sig=AGAIN`.
struct Generations {
    bucket: String,
    asked: std::sync::Mutex<std::collections::HashMap<u64, u32>>,
}

impl Respond for Generations {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        let body: Value = serde_json::from_slice(&request.body).unwrap();
        let mut asked = self.asked.lock().unwrap();
        let parts: Vec<Value> = body["numbers"]
            .as_array()
            .unwrap()
            .iter()
            .map(|n| {
                let n = n.as_u64().unwrap();
                let times = asked.entry(n).or_insert(0);
                *times += 1;
                let sig = if *times == 1 { "FIRST" } else { "AGAIN" };
                json!({ "number": n, "url": format!("{}/bucket/part/{n}?sig={sig}", self.bucket) })
            })
            .collect();
        ResponseTemplate::new(200).set_body_json(json!({ "parts": parts }))
    }
}

/// The bucket refuses part 2 with a 403 on the addresses `refused` names (an
/// address that expired), and takes every other part.
struct Expired {
    refused: &'static [&'static str],
}

impl Respond for Expired {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        let query = request.url.query().unwrap_or("");
        let expired = self.refused.iter().any(|sig| query == format!("sig={sig}"));
        if request.url.path() == "/bucket/part/2" && expired {
            ResponseTemplate::new(403)
        } else {
            Tagged.respond(request)
        }
    }
}

impl World {
    async fn generations_plan(&self, refused: &'static [&'static str]) {
        self.answer(
            "output",
            200,
            json!({ "upload": {
                "url": null, "headers": null, "partBytes": 1000, "parts": 3,
            }}),
        )
        .await;
        Mock::given(method("POST"))
            .and(path(route("parts")))
            .respond_with(Generations {
                bucket: self.server.uri(),
                asked: Default::default(),
            })
            .mount(&self.server)
            .await;
        Mock::given(method("PUT"))
            .and(path_regex("^/bucket/part/[0-9]+$"))
            .respond_with(Expired { refused })
            .mount(&self.server)
            .await;
    }

    /// The numbers each `parts` call asked for, in order.
    async fn asked_numbers(&self) -> Vec<Value> {
        self.requests("POST", &route("parts"))
            .await
            .iter()
            .map(|r| body_of(r)["numbers"].clone())
            .collect()
    }

    /// The `sig` of each `PUT` of part 2, in order.
    async fn part_two_puts(&self) -> Vec<String> {
        self.requests("PUT", "/bucket/part/2")
            .await
            .iter()
            .map(|r| r.url.query().unwrap_or("").to_owned())
            .collect()
    }
}

#[tokio::test]
async fn an_expired_part_address_is_asked_again() {
    // Part 2's first address is refused with a 403, as an address past its
    // hour is: it is asked again, once, and the part sent to the new one.
    let w = world().await;
    w.generations_plan(&["FIRST"]).await;
    w.answer("done", 200, json!({ "variant": {} })).await;
    w.send(&w.made(2500)).await.unwrap();
    assert_eq!(w.asked_numbers().await, [json!([1, 2, 3]), json!([2])]);
    assert_eq!(w.part_two_puts().await, ["sig=FIRST", "sig=AGAIN"]);
    let done = body_of(&w.requests("POST", &route("done")).await[0]);
    assert_eq!(
        done["parts"][1],
        json!({ "number": 2, "etag": "\"etag-2\"" })
    );

    // The new address refused too: no third address; its three tries fail
    // as any other, and the detail names no address.
    let w = world().await;
    w.generations_plan(&["FIRST", "AGAIN"]).await;
    w.answer("done", 200, json!({ "variant": {} })).await;
    let err = w.send(&w.made(2500)).await.unwrap_err();
    let JobError::Upload(detail) = err else {
        panic!("expected Upload, got {err:?}")
    };
    assert_eq!(detail, "The storage answered 403");
    assert_eq!(w.asked_numbers().await, [json!([1, 2, 3]), json!([2])]);
    assert_eq!(
        w.part_two_puts().await,
        ["sig=FIRST", "sig=AGAIN", "sig=AGAIN", "sig=AGAIN"]
    );
    assert!(w.requests("PUT", "/bucket/part/3").await.is_empty());
    assert!(w.requests("POST", &route("done")).await.is_empty());
}

#[tokio::test]
async fn upload_gives_up_after_three_tries() {
    // A bucket that fails: three tries, then `Upload` with no address in it, and no `done`.
    let w = world().await;
    w.single_plan().await;
    Mock::given(method("PUT"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&w.server)
        .await;
    w.answer("done", 200, json!({})).await;
    let err = w.send(&w.made(10)).await.unwrap_err();
    let JobError::Upload(detail) = err else {
        panic!("expected Upload, got {err:?}")
    };
    assert_eq!(detail, "The storage answered 500");
    assert_eq!(w.requests("PUT", "/bucket").await.len(), 3);
    assert!(w.requests("POST", &route("done")).await.is_empty());

    // `output` refused for a reason the server failed the job with: no `PUT`.
    let w = world().await;
    w.answer("output", 409, json!({ "error": "quota_exceeded" }))
        .await;
    let err = w.send(&w.made(10)).await.unwrap_err();
    assert!(
        matches!(&err, JobError::Refused(code) if code == "quota_exceeded"),
        "{err:?}"
    );
    assert!(w.requests("PUT", "/").await.is_empty());

    // `done` refused: the bytes are not there.
    let w = world().await;
    w.single_plan().await;
    Mock::given(method("PUT"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&w.server)
        .await;
    w.answer("done", 409, json!({ "error": "not_uploaded" }))
        .await;
    let err = w.send(&w.made(10)).await.unwrap_err();
    assert!(
        matches!(&err, JobError::Upload(code) if code == "not_uploaded"),
        "{err:?}"
    );
}

#[tokio::test]
async fn a_part_without_an_etag_is_a_failed_try() {
    let w = world().await;
    w.answer(
        "output",
        200,
        json!({ "upload": { "url": null, "headers": null, "partBytes": 10, "parts": 1 } }),
    )
    .await;
    Mock::given(method("POST"))
        .and(path(route("parts")))
        .respond_with(Addresses(w.server.uri()))
        .mount(&w.server)
        .await;
    Mock::given(method("PUT"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&w.server)
        .await;
    let err = w.send(&w.made(10)).await.unwrap_err();
    let JobError::Upload(detail) = err else {
        panic!("expected Upload, got {err:?}")
    };
    assert!(!detail.contains("SECRET_SIG"), "{detail}");
    assert!(detail.contains("ETag"), "{detail}");
    assert_eq!(w.requests("PUT", "/bucket").await.len(), 3);
    assert!(w.requests("POST", &route("done")).await.is_empty());
}

#[tokio::test]
async fn a_plain_http_address_is_never_sent_to() {
    let w = world().await;
    w.answer(
        "output",
        200,
        json!({ "upload": {
            "url": "http://198.51.100.7/result?sig=SECRET_SIG",
            "headers": {}, "partBytes": 0, "parts": 0,
        }}),
    )
    .await;
    let err = w.send(&w.made(10)).await.unwrap_err();
    let JobError::Upload(detail) = err else {
        panic!("expected Upload, got {err:?}")
    };
    assert_eq!(detail, "The storage's address is not secure");
    assert!(w.requests("POST", &route("done")).await.is_empty());
}

#[tokio::test]
async fn other_refusals_of_output_are_not_the_servers_failure() {
    // A 400 does not fail the job on the server: the app must report it.
    let w = world().await;
    w.answer("output", 400, json!({ "error": "invalid_request" }))
        .await;
    let err = w.send(&w.made(10)).await.unwrap_err();
    assert!(
        matches!(&err, JobError::Upload(code) if code == "invalid_request"),
        "{err:?}"
    );
}

#[tokio::test]
async fn the_server_away_is_waited_for() {
    // `output`, `parts` and `done` each fail twice with no answer (a 503, a 429), then answer.
    let w = world().await;
    for action in ["output", "parts", "done"] {
        for status in [503, 429] {
            Mock::given(method("POST"))
                .and(path(route(action)))
                .respond_with(ResponseTemplate::new(status))
                .up_to_n_times(1)
                .with_priority(1)
                .mount(&w.server)
                .await;
        }
    }
    w.parts_plan(1000, 2).await;
    w.answer("done", 200, json!({ "variant": {} })).await;
    w.send(&w.made(1500)).await.unwrap();
    assert_eq!(w.requests("POST", &route("output")).await.len(), 3);
    assert_eq!(w.requests("POST", &route("parts")).await.len(), 3);
    assert_eq!(w.requests("POST", &route("done")).await.len(), 3);
    assert_eq!(w.requests("PUT", "/bucket").await.len(), 2);
}

#[tokio::test]
async fn a_refusal_of_output_with_no_code_says_its_status() {
    let w = world().await;
    w.answer("output", 409, json!({})).await;
    let err = w.send(&w.made(10)).await.unwrap_err();
    assert!(
        matches!(&err, JobError::Upload(detail) if detail == "The server answered 409"),
        "{err:?}"
    );
}

/// How the stand-in bucket below treats a `PUT`.
#[derive(Clone, Copy)]
enum Bucket {
    /// Accepts the connection and reads nothing.
    ReadsNothing,
    /// Reads the whole body and never answers.
    NeverAnswers,
    /// Reads `bytes` every `every`, then answers 200.
    Slow { bytes: usize, every: Duration },
}

/// A bucket on a raw socket, where wiremock cannot stall. Answers its address
/// and the count of connections it took.
async fn bucket(kind: Bucket) -> (String, Arc<AtomicUsize>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let socket = tokio::net::TcpSocket::new_v4().unwrap();
    // A small window, so that the sender's stream waits on the reader.
    socket.set_recv_buffer_size(16 * 1024).unwrap();
    socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let listener = socket.listen(16).unwrap();
    let address = format!(
        "http://{}/result?sig=SECRET_SIG",
        listener.local_addr().unwrap()
    );
    let connections = Arc::new(AtomicUsize::new(0));
    let count = connections.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            count.fetch_add(1, Ordering::SeqCst);
            tokio::spawn(async move {
                if let Bucket::ReadsNothing = kind {
                    tokio::time::sleep(Duration::from_secs(60)).await;
                    return;
                }
                let step = match kind {
                    Bucket::Slow { bytes, .. } => bytes,
                    _ => 64 * 1024,
                };
                let mut buffer = vec![0u8; step];
                let mut seen = Vec::new();
                let head_end = loop {
                    if let Some(at) = seen.windows(4).position(|w| w == b"\r\n\r\n") {
                        break at + 4;
                    }
                    match socket.read(&mut buffer).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => seen.extend_from_slice(&buffer[..n]),
                    }
                };
                let head = String::from_utf8_lossy(&seen[..head_end]).to_lowercase();
                let length: usize = head
                    .lines()
                    .find_map(|l| l.strip_prefix("content-length:"))
                    .map(|v| v.trim().parse().unwrap())
                    .unwrap();
                let mut read = seen.len() - head_end;
                while read < length {
                    if let Bucket::Slow { every, .. } = kind {
                        tokio::time::sleep(every).await;
                    }
                    match socket.read(&mut buffer).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => read += n,
                    }
                }
                if let Bucket::NeverAnswers = kind {
                    tokio::time::sleep(Duration::from_secs(60)).await;
                    return;
                }
                let _ = socket
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n")
                    .await;
            });
        }
    });
    (address, connections)
}

impl World {
    async fn single_plan_to(&self, url: &str) {
        self.answer(
            "output",
            200,
            json!({ "upload": { "url": url, "headers": {}, "partBytes": 0, "parts": 0 } }),
        )
        .await;
        self.answer("done", 200, json!({ "variant": {} })).await;
    }

    async fn send_with(&self, made: &Made, waits: &Waits) -> Result<(), JobError> {
        send_result_with(
            &self.client,
            Uuid::from_u128(JOB),
            made,
            &|_| {},
            &CancellationToken::new(),
            waits,
        )
        .await
    }
}

fn idle(limit: Duration) -> Waits {
    Waits {
        server_unit: Duration::from_millis(5),
        transfer: Pacing {
            retry_unit: Duration::from_millis(5),
            idle_limit: limit,
        },
    }
}

#[tokio::test]
async fn a_stalled_bucket_fails_the_try_at_the_idle_limit() {
    for kind in [Bucket::ReadsNothing, Bucket::NeverAnswers] {
        let w = world().await;
        let (address, connections) = bucket(kind).await;
        w.single_plan_to(&address).await;
        let made = w.made(256 * 1024);
        let started = Instant::now();
        let waits = idle(Duration::from_millis(200));
        let call = w.send_with(&made, &waits);
        let err = tokio::time::timeout(Duration::from_secs(5), call)
            .await
            .expect("the idle limit ends each try")
            .unwrap_err();
        let JobError::Upload(detail) = err else {
            panic!("expected Upload, got {err:?}")
        };
        assert_eq!(detail, "The storage did not answer in time");
        assert_eq!(connections.load(Ordering::SeqCst), 3);
        assert!(started.elapsed() >= Duration::from_millis(600));
        assert!(w.requests("POST", &route("done")).await.is_empty());
    }
}

#[tokio::test]
async fn a_slow_but_moving_bucket_is_never_cut() {
    let w = world().await;
    let (address, connections) = bucket(Bucket::Slow {
        bytes: 32 * 1024,
        every: Duration::from_millis(10),
    })
    .await;
    w.single_plan_to(&address).await;
    let made = w.made(4 * 1024 * 1024);
    let limit = Duration::from_millis(500);
    let started = Instant::now();
    w.send_with(&made, &idle(limit)).await.unwrap();
    assert!(
        started.elapsed() > limit,
        "the whole upload took longer than the idle limit"
    );
    assert_eq!(connections.load(Ordering::SeqCst), 1);
    assert_eq!(w.requests("POST", &route("done")).await.len(), 1);
}
