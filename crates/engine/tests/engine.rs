mod support;

use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use engine::api::{ApiError, CheckIn, CheckInAnswer, Credentials};
use engine::download::Pacing;
use engine::engine::{CheckInCall, Config, Connection, Engine, Handle, Status, Tuning};
use engine::host::Host;
use engine::job::Waits;
use engine::tools::Tools;
use serde_json::{Value, json};
use support::Pictures;
use url::Url;
use uuid::Uuid;
use wiremock::matchers::{method, path, path_regex};
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

const KEY: &str = "lk_secret_key_value";
const NAME: &str = "Studio PC";
const CHECK_IN: &str = "/library/transcoder/check-in";
const JOB_ROUTE: &str = r"^/library/transcoder/jobs/[0-9a-f-]{36}/";

#[derive(Default)]
struct FakeHost {
    awake: Mutex<Vec<bool>>,
}

impl Host for FakeHost {
    fn free_space(&self, _dir: &Path) -> std::io::Result<u64> {
        Ok(1 << 40)
    }
    fn keep_awake(&self, on: bool) {
        self.awake.lock().unwrap().push(on);
    }
}

impl FakeHost {
    fn awake(&self) -> Vec<bool> {
        self.awake.lock().unwrap().clone()
    }
}

fn waits() -> Waits {
    Waits {
        server_unit: Duration::from_millis(5),
        transfer: Pacing {
            retry_unit: Duration::from_millis(5),
            idle_limit: Duration::from_secs(5),
        },
    }
}

/// A WebP at full size and under a size no noise reaches at once: a few encodes.
fn slow_webp() -> Value {
    json!({ "maxWidth": 3000, "maxHeight": 2000, "maxBytes": 300_000, "format": "WEBP" })
}

/// An AVIF of a large photograph under a size it never fits: encodes for a long time.
fn endless_avif() -> Value {
    json!({ "maxWidth": 6000, "maxHeight": 4000, "maxBytes": 1_000, "format": "AVIF" })
}

fn small_webp() -> Value {
    json!({ "maxWidth": 800, "maxHeight": 800, "maxBytes": 100_000, "format": "WEBP" })
}

/// A job whose asset's object has the job's own identifier.
fn job_json(id: u128, size: u64, settings: Value) -> Value {
    let id = Uuid::from_u128(id);
    json!({
        "id": id,
        "kind": "IMAGE",
        "recipeName": "web",
        "settings": settings,
        "asset": {
            "id": Uuid::from_u128(7),
            "name": "a.jpg",
            "size": size,
            "contentType": "image/jpeg",
            "objectId": id,
        },
    })
}

fn answer(job: Option<Value>, cancelled: bool) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(json!({
        "name": NAME,
        "cancelled": cancelled,
        "job": job,
    }))
}

fn body_of(request: &Request) -> Value {
    serde_json::from_slice(&request.body).unwrap()
}

/// The job of a job route's address.
fn job_of(request: &Request) -> Uuid {
    let segments: Vec<&str> = request.url.path().split('/').collect();
    Uuid::parse_str(segments[4]).unwrap()
}

type Script = dyn Fn(usize, &Value) -> ResponseTemplate + Send + Sync;

/// Answers the n-th check-in (from 0) with what the script says for its body.
struct CheckIns {
    count: AtomicUsize,
    script: Box<Script>,
}

impl Respond for CheckIns {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        let n = self.count.fetch_add(1, Ordering::SeqCst);
        (self.script)(n, &body_of(request))
    }
}

/// `source` for any job: the original at the bucket, under the job's identifier.
struct Source {
    bucket: String,
    size: u64,
}

impl Respond for Source {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        ResponseTemplate::new(200).set_body_json(json!({
            "url": format!("{}/bucket/original?sig=SECRET_SIG", self.bucket),
            "objectId": job_of(request),
            "size": self.size,
        }))
    }
}

/// Answers 503 while `away` is set, else `then`.
struct Gate {
    away: Arc<AtomicBool>,
    then: ResponseTemplate,
}

impl Respond for Gate {
    fn respond(&self, _: &Request) -> ResponseTemplate {
        if self.away.load(Ordering::SeqCst) {
            ResponseTemplate::new(503)
        } else {
            self.then.clone()
        }
    }
}

struct World {
    server: MockServer,
    dir: tempfile::TempDir,
    pics: Pictures,
    host: Arc<FakeHost>,
    /// While set, `output` answers 503.
    away: Arc<AtomicBool>,
}

async fn world() -> World {
    World {
        server: MockServer::start().await,
        dir: tempfile::tempdir().unwrap(),
        pics: Pictures::new(),
        host: Arc::new(FakeHost::default()),
        away: Arc::new(AtomicBool::new(false)),
    }
}

impl World {
    fn config(&self) -> Config {
        Config {
            credentials: Credentials {
                server: Url::parse(&self.server.uri()).unwrap(),
                key: KEY.into(),
                account: "ana".into(),
            },
            app_version: engine::VERSION.into(),
            data_dir: self.dir.path().to_owned(),
            tools: Tools::on_path(),
            check_in_every: Duration::from_millis(50),
        }
    }

    fn start(&self) -> Handle {
        Engine::start_with(
            self.config(),
            self.host.clone(),
            Tuning {
                waits: waits(),
                check_in: None,
            },
        )
    }

    async fn check_ins(
        &self,
        script: impl Fn(usize, &Value) -> ResponseTemplate + Send + Sync + 'static,
    ) {
        Mock::given(method("POST"))
            .and(path(CHECK_IN))
            .respond_with(CheckIns {
                count: AtomicUsize::new(0),
                script: Box::new(script),
            })
            .mount(&self.server)
            .await;
    }

    async fn job_route(&self, action: &str, responder: impl Respond + 'static) {
        Mock::given(method("POST"))
            .and(path_regex(format!("{JOB_ROUTE}{action}$")))
            .respond_with(responder)
            .mount(&self.server)
            .await;
    }

    /// Serves `file` as the original of every job, takes every result, and
    /// answers `done`; `output` answers 503 while `away` is set. Answers the size.
    async fn serve(&self, file: &Path) -> u64 {
        let bytes = std::fs::read(file).unwrap();
        let size = bytes.len() as u64;
        self.job_route(
            "source",
            Source {
                bucket: self.server.uri(),
                size,
            },
        )
        .await;
        Mock::given(method("GET"))
            .and(path("/bucket/original"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(bytes))
            .mount(&self.server)
            .await;
        let plan = json!({ "upload": {
            "url": format!("{}/bucket/result?sig=SECRET_SIG", self.server.uri()),
            "headers": {},
            "partBytes": 0, "parts": 0,
        }});
        self.job_route(
            "output",
            Gate {
                away: self.away.clone(),
                then: ResponseTemplate::new(200).set_body_json(plan),
            },
        )
        .await;
        Mock::given(method("PUT"))
            .and(path("/bucket/result"))
            .respond_with(ResponseTemplate::new(200))
            .mount(&self.server)
            .await;
        self.job_route(
            "done",
            ResponseTemplate::new(200).set_body_json(json!({ "variant": {} })),
        )
        .await;
        self.job_route("fail", ResponseTemplate::new(204)).await;
        size
    }

    async fn all_requests(&self) -> Vec<Request> {
        self.server.received_requests().await.unwrap()
    }

    /// The requests of a job route, `source` say, of any job.
    async fn job_requests(&self, action: &str) -> Vec<Request> {
        let suffix = format!("/{action}");
        self.all_requests()
            .await
            .into_iter()
            .filter(|r| r.url.path().starts_with("/library/transcoder/jobs/"))
            .filter(|r| r.url.path().ends_with(&suffix))
            .collect()
    }

    async fn check_in_bodies(&self) -> Vec<Value> {
        self.all_requests()
            .await
            .iter()
            .filter(|r| r.url.path() == CHECK_IN)
            .map(body_of)
            .collect()
    }

    fn work_dir(&self) -> PathBuf {
        self.dir.path().join("work")
    }

    fn work_files(&self) -> Vec<PathBuf> {
        match std::fs::read_dir(self.work_dir()) {
            Ok(entries) => entries.map(|e| e.unwrap().path()).collect(),
            Err(_) => Vec::new(),
        }
    }

    /// Whether a `vips thumbnail` of an original of this world runs now, a child of this test.
    fn encoding(&self) -> bool {
        let pattern = format!("thumbnail {}", self.dir.path().display());
        let found = std::process::Command::new("pgrep")
            .arg("-P")
            .arg(std::process::id().to_string())
            .arg("-f")
            .arg(&pattern)
            .output()
            .expect("pgrep");
        !found.stdout.is_empty()
    }

    async fn until_encoding(&self, bound: Duration) {
        let started = Instant::now();
        while !self.encoding() {
            assert!(started.elapsed() < bound, "no encode within {bound:?}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// The job routes reached (`output`, `done`, `fail`) that a cancelled job never reaches.
    async fn reports(&self) -> Vec<String> {
        let mut seen = Vec::new();
        for action in ["output", "done", "fail"] {
            for r in self.job_requests(action).await {
                seen.push(r.url.path().to_owned());
            }
        }
        seen
    }
}

async fn until(
    handle: &Handle,
    bound: Duration,
    what: &str,
    mut test: impl FnMut(&Status) -> bool,
) -> Status {
    let mut status = handle.status();
    let reached = tokio::time::timeout(bound, status.wait_for(|s| test(s)))
        .await
        .ok()
        .and_then(|r| r.ok().map(|s| s.clone()));
    match reached {
        Some(s) => s,
        None => panic!("{what} within {bound:?}: {:?}", *status.borrow()),
    }
}

fn last_result(s: &Status) -> Option<&str> {
    s.recent.first().map(|f| f.result.as_str())
}

#[tokio::test(flavor = "multi_thread")]
async fn check_in_says_what_the_app_is_doing() {
    let w = world().await;
    let size = w.serve(&w.pics.photo(3000, 2000)).await;
    w.check_ins(move |n, _| {
        if n == 1 {
            answer(Some(job_json(1, size, slow_webp())), false)
        } else {
            answer(None, false)
        }
    })
    .await;
    let h = w.start();
    until(&h, Duration::from_secs(5), "the job under way", |s| {
        s.job.as_ref().is_some_and(|j| j.percent >= 10)
    })
    .await;
    h.set_paused(true);
    let s = until(&h, Duration::from_secs(60), "the job done", |s| {
        last_result(s) == Some("done")
    })
    .await;
    // Two more check-ins after the job, both paused and with no job.
    let after = w.check_in_bodies().await.len();
    let started = Instant::now();
    while w.check_in_bodies().await.len() < after + 2 {
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "check-ins stopped"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    h.stop().await;

    let bodies = w.check_in_bodies().await;
    assert_eq!(
        bodies[0],
        json!({ "appVersion": engine::VERSION, "gpuEncoder": null, "paused": false, "job": null })
    );
    let with_job: Vec<&Value> = bodies.iter().filter(|b| !b["job"].is_null()).collect();
    assert!(!with_job.is_empty());
    assert!(
        with_job
            .iter()
            .all(|b| b["job"]["id"] == json!(Uuid::from_u128(1)))
    );
    let percents: Vec<u64> = with_job
        .iter()
        .map(|b| b["job"]["progress"].as_u64().unwrap())
        .collect();
    assert!(
        percents.windows(2).all(|p| p[0] <= p[1]),
        "the percent fell: {percents:?}"
    );
    assert!(
        percents.first() < percents.last(),
        "the percent never rose: {percents:?}"
    );
    let first_paused = bodies
        .iter()
        .position(|b| b["paused"] == json!(true))
        .expect("a paused check-in");
    assert!(
        bodies[first_paused..]
            .iter()
            .all(|b| b["paused"] == json!(true))
    );
    assert!(
        bodies[..first_paused]
            .iter()
            .all(|b| b["paused"] == json!(false))
    );
    let last = bodies.last().unwrap();
    assert_eq!(last["job"], Value::Null);

    assert_eq!(s.name.as_deref(), Some(NAME));
    assert_eq!(s.connection, Connection::Online);
    assert!(s.paused);
    assert_eq!(s.server, "127.0.0.1");
    assert_eq!(s.account, "ana");
    assert!(s.job.is_none());
    assert_eq!(s.recent.len(), 1);
    assert_eq!(s.recent[0].file, "a.jpg");
    assert_eq!(s.recent[0].recipe, "web");
    assert_eq!(s.cache_bytes, size);
    let text = serde_json::to_string(&s).unwrap();
    assert!(!text.contains(KEY), "{text}");
    assert!(!text.contains(&w.server.uri()), "{text}");
    let drawn: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(drawn["connection"], "online");
    assert_eq!(drawn["cacheBytes"], size);
    assert_eq!(drawn["recent"][0]["result"], "done");
    assert!(drawn["recent"][0]["at"].is_string(), "{text}");
}

#[tokio::test(flavor = "multi_thread")]
async fn one_job_at_a_time() {
    let w = world().await;
    let size = w.serve(&w.pics.flat(64, 48)).await;
    // Every answer offers a new job.
    w.check_ins(move |n, _| answer(Some(job_json(1000 + n as u128, size, small_webp())), false))
        .await;
    let h = w.start();
    until(&h, Duration::from_secs(15), "two jobs done", |s| {
        s.recent.iter().filter(|f| f.result == "done").count() >= 2
    })
    .await;
    h.stop().await;

    // In the order the server saw them: each job's `source`, then its `done`,
    // before the next job's `source`.
    let mut events = Vec::new();
    for r in w.all_requests().await {
        let p = r.url.path();
        if p.ends_with("/source") {
            events.push(("source", job_of(&r)));
        } else if p.ends_with("/done") {
            events.push(("done", job_of(&r)));
        }
    }
    assert!(events.len() >= 4, "{events:?}");
    for (i, pair) in events.chunks(2).enumerate() {
        assert_eq!(pair[0].0, "source", "event {}: {events:?}", 2 * i);
        if let Some(done) = pair.get(1) {
            assert_eq!(*done, ("done", pair[0].1), "{events:?}");
        }
    }
    // A check-in never names a job other than the last one started.
    let started: Vec<Uuid> = events
        .iter()
        .filter(|e| e.0 == "source")
        .map(|e| e.1)
        .collect();
    let named: Vec<Uuid> = w
        .check_in_bodies()
        .await
        .iter()
        .filter(|b| !b["job"].is_null())
        .map(|b| Uuid::parse_str(b["job"]["id"].as_str().unwrap()).unwrap())
        .fold(Vec::new(), |mut seen, id| {
            if seen.last() != Some(&id) {
                seen.push(id);
            }
            seen
        });
    assert!(started.starts_with(&named), "{named:?} {started:?}");

    let awake = w.host.awake();
    assert!(awake.len() >= 4, "{awake:?}");
    assert!(awake.len() % 2 == 0, "{awake:?}");
    for (i, on) in awake.iter().enumerate() {
        assert_eq!(*on, i % 2 == 0, "{awake:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn cancelled_job_stops_and_reports_nothing() {
    let w = world().await;
    let size = w.serve(&w.pics.photo(6000, 4000)).await;
    let cancel = Arc::new(AtomicBool::new(false));
    let said = cancel.clone();
    w.check_ins(move |n, body| {
        if n == 0 {
            answer(Some(job_json(1, size, endless_avif())), false)
        } else {
            answer(None, said.load(Ordering::SeqCst) && !body["job"].is_null())
        }
    })
    .await;
    let h = w.start();
    w.until_encoding(Duration::from_secs(20)).await;
    assert!(h.status().borrow().job.is_some());
    let fired = Instant::now();
    cancel.store(true, Ordering::SeqCst);
    let s = until(&h, Duration::from_secs(1), "the job stopped", |s| {
        s.job.is_none() && !s.recent.is_empty()
    })
    .await;
    assert!(
        fired.elapsed() < Duration::from_secs(1),
        "{:?}",
        fired.elapsed()
    );
    assert_eq!(last_result(&s), Some("cancelled"));
    assert_eq!(s.recent[0].reason, None);
    assert!(w.work_files().is_empty(), "{:?}", w.work_files());
    assert!(!w.encoding(), "the encode still runs");
    assert!(w.reports().await.is_empty(), "{:?}", w.reports().await);
    assert_eq!(w.host.awake(), [true, false]);
    h.stop().await;

    // `source` answering 404 from the start: the job is no longer the app's.
    let w = world().await;
    w.job_route("source", ResponseTemplate::new(404)).await;
    w.job_route("fail", ResponseTemplate::new(204)).await;
    w.check_ins(|n, _| {
        if n == 0 {
            answer(Some(job_json(1, 10, small_webp())), false)
        } else {
            answer(None, false)
        }
    })
    .await;
    let h = w.start();
    let s = until(&h, Duration::from_secs(5), "the job dropped", |s| {
        s.job.is_none() && !s.recent.is_empty()
    })
    .await;
    assert_eq!(last_result(&s), Some("cancelled"));
    assert!(w.work_files().is_empty(), "{:?}", w.work_files());
    assert!(w.reports().await.is_empty(), "{:?}", w.reports().await);
    assert_eq!(w.host.awake(), [true, false]);
    h.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn server_away_job_carries_on() {
    let w = world().await;
    let size = w.serve(&w.pics.photo(3000, 2000)).await;
    let away = w.away.clone();
    // From the answer that hands out the job, the server is away.
    w.check_ins(move |n, _| {
        if away.load(Ordering::SeqCst) {
            ResponseTemplate::new(503)
        } else if n == 0 {
            away.store(true, Ordering::SeqCst);
            answer(Some(job_json(1, size, slow_webp())), false)
        } else {
            answer(None, false)
        }
    })
    .await;
    let h = w.start();
    until(&h, Duration::from_secs(5), "unreachable with a job", |s| {
        s.connection == Connection::Unreachable && s.job.is_some()
    })
    .await;
    let mut lost = false;
    until(&h, Duration::from_secs(60), "the percent at 90", |s| {
        lost |= s.job.is_none() || s.connection != Connection::Unreachable;
        s.job.as_ref().is_some_and(|j| j.percent >= 90)
    })
    .await;
    assert!(
        !lost,
        "the job or the connection changed while the server was away"
    );
    // `output` was asked and not answered.
    let started = Instant::now();
    while w.job_requests("output").await.len() < 2 {
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "output asked again"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(h.status().borrow().connection, Connection::Unreachable);
    assert!(w.job_requests("done").await.is_empty());

    w.away.store(false, Ordering::SeqCst);
    let s = until(&h, Duration::from_secs(5), "the job done", |s| {
        last_result(s) == Some("done") && s.connection == Connection::Online
    })
    .await;
    assert!(s.job.is_none());
    assert_eq!(w.job_requests("done").await.len(), 1);
    assert!(w.job_requests("fail").await.is_empty());
    h.stop().await;
}

type Answer = Pin<Box<dyn Future<Output = Result<CheckInAnswer, ApiError>> + Send + 'static>>;

/// A check-in that tells the time of each call and fails the first seven, each
/// in another way a server can be away.
struct AwayThenBack {
    calls: AtomicUsize,
    seen: tokio::sync::mpsc::UnboundedSender<tokio::time::Instant>,
}

impl CheckInCall for AwayThenBack {
    fn check_in<'a>(
        &'a self,
        _body: &'a CheckIn,
    ) -> Pin<Box<dyn Future<Output = Result<CheckInAnswer, ApiError>> + Send + 'a>> {
        let n = self.calls.fetch_add(1, Ordering::SeqCst);
        let _ = self.seen.send(tokio::time::Instant::now());
        let answer: Answer = Box::pin(async move {
            match n {
                0 => Err(ApiError::Unreachable("no answer".into())),
                1 => Err(ApiError::Refused {
                    status: 503,
                    code: String::new(),
                }),
                2 => Err(ApiError::Gone),
                3 => Err(ApiError::Unreadable),
                4 => Err(ApiError::Refused {
                    status: 429,
                    code: String::new(),
                }),
                5 => Err(ApiError::Refused {
                    status: 400,
                    code: "bad".into(),
                }),
                6 => Err(ApiError::Unreachable("no answer".into())),
                _ => Ok(CheckInAnswer {
                    name: NAME.into(),
                    cancelled: false,
                    job: None,
                }),
            }
        });
        answer
    }
}

/// The waits of `server_away_job_carries_on`, on a paused clock: the check-in
/// is a fake, since a paused clock jumps past real sockets.
#[tokio::test(start_paused = true)]
async fn server_away_waits_double_to_a_minute() {
    let dir = tempfile::tempdir().unwrap();
    let (seen, mut calls) = tokio::sync::mpsc::unbounded_channel();
    let fake = Arc::new(AwayThenBack {
        calls: AtomicUsize::new(0),
        seen,
    });
    let config = Config {
        credentials: Credentials {
            server: Url::parse("http://127.0.0.1:9/").unwrap(),
            key: KEY.into(),
            account: "ana".into(),
        },
        app_version: engine::VERSION.into(),
        data_dir: dir.path().to_owned(),
        tools: Tools::on_path(),
        check_in_every: Duration::from_secs(2),
    };
    let start = tokio::time::Instant::now();
    let h = Engine::start_with(
        config,
        Arc::new(FakeHost::default()),
        Tuning {
            waits: Waits::default(),
            check_in: Some(fake),
        },
    );
    let mut at = Vec::new();
    for n in 0..10 {
        // On the paused clock the bound passes at once when nothing else is due.
        let call = tokio::time::timeout(Duration::from_secs(600), calls.recv());
        at.push(call.await.expect("a check-in").unwrap());
        match n {
            1 => assert_eq!(h.status().borrow().connection, Connection::Unreachable),
            8 => assert_eq!(h.status().borrow().connection, Connection::Online),
            _ => {}
        }
    }
    assert_eq!(at[0], start, "the first check-in goes at once");
    let gaps: Vec<u64> = at.windows(2).map(|p| (p[1] - p[0]).as_secs()).collect();
    assert_eq!(gaps, [5, 10, 20, 40, 60, 60, 60, 2, 2]);
    h.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn unauthorized_ends_the_work() {
    let w = world().await;
    let size = w.serve(&w.pics.photo(6000, 4000)).await;
    let cut = Arc::new(AtomicBool::new(false));
    let said = cut.clone();
    w.check_ins(move |n, _| {
        if said.load(Ordering::SeqCst) {
            ResponseTemplate::new(401).set_body_json(json!({ "error": "unauthorized" }))
        } else if n == 0 {
            answer(Some(job_json(1, size, endless_avif())), false)
        } else {
            answer(None, false)
        }
    })
    .await;
    let h = w.start();
    w.until_encoding(Duration::from_secs(20)).await;
    let fired = Instant::now();
    cut.store(true, Ordering::SeqCst);
    let s = until(&h, Duration::from_secs(1), "unauthorized", |s| {
        s.connection == Connection::Unauthorized
    })
    .await;
    assert!(
        fired.elapsed() < Duration::from_secs(1),
        "{:?}",
        fired.elapsed()
    );
    assert!(s.job.is_none());
    assert_eq!(last_result(&s), Some("cancelled"));
    assert!(w.work_files().is_empty(), "{:?}", w.work_files());
    assert!(!w.encoding(), "the encode still runs");
    assert!(w.reports().await.is_empty(), "{:?}", w.reports().await);
    assert_eq!(w.host.awake(), [true, false]);
    let sent = w.all_requests().await.len();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        w.all_requests().await.len(),
        sent,
        "a request after the 401"
    );
    assert_eq!(h.status().borrow().connection, Connection::Unauthorized);
    h.stop().await;

    // The job's own call answered 401.
    let w = world().await;
    w.job_route(
        "source",
        ResponseTemplate::new(401).set_body_json(json!({ "error": "unauthorized" })),
    )
    .await;
    w.check_ins(|n, _| {
        if n == 0 {
            answer(Some(job_json(1, 10, small_webp())), false)
        } else {
            answer(None, false)
        }
    })
    .await;
    let h = w.start();
    let s = until(&h, Duration::from_secs(5), "unauthorized", |s| {
        s.connection == Connection::Unauthorized
    })
    .await;
    assert!(s.job.is_none());
    assert_eq!(w.host.awake(), [true, false]);
    let sent = w.all_requests().await.len();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        w.all_requests().await.len(),
        sent,
        "a request after the 401"
    );
    h.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn stop_reports_nothing() {
    let w = world().await;
    let size = w.serve(&w.pics.photo(6000, 4000)).await;
    w.check_ins(move |n, _| {
        if n == 0 {
            answer(Some(job_json(1, size, endless_avif())), false)
        } else {
            answer(None, false)
        }
    })
    .await;
    let h = w.start();
    w.until_encoding(Duration::from_secs(20)).await;
    tokio::time::timeout(Duration::from_secs(2), h.stop())
        .await
        .expect("stop ends the job at once");
    assert!(!w.encoding(), "the encode still runs");
    assert!(w.reports().await.is_empty(), "{:?}", w.reports().await);
    assert_eq!(w.host.awake(), [true, false]);

    // What a killed run would leave in `work/`.
    let left = w.work_dir().join("left-over");
    std::fs::create_dir_all(&left).unwrap();
    std::fs::write(left.join("out.avif"), b"half").unwrap();
    let h = w.start();
    let s = until(&h, Duration::from_secs(5), "online", |s| {
        s.connection == Connection::Online
    })
    .await;
    assert!(w.work_files().is_empty(), "{:?}", w.work_files());
    let original = w
        .dir
        .path()
        .join("originals")
        .join(Uuid::from_u128(1).to_string());
    assert_eq!(std::fs::metadata(&original).unwrap().len(), size);
    assert_eq!(s.cache_bytes, size);
    // With no job in hand, clearing the cache removes the original.
    assert_eq!(h.clear_cache().await, size);
    assert!(!original.exists());
    until(&h, Duration::from_secs(1), "the cache empty", |s| {
        s.cache_bytes == 0
    })
    .await;
    h.stop().await;
}
