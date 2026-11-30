mod support;

use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use engine::api::{ApiError, CheckIn, CheckInAnswer, Credentials};
use engine::api::{Asset, Job, Kind};
use engine::download::Pacing;
use engine::engine::{
    CheckInCall, CheckInFuture, CheckedAgain, Config, Connection, Engine, GpuSearch, Handle,
    JobCall, JobFuture, StartError, Status, ToolsPresent, Tuning,
};
use engine::host::Host;
use engine::job::{JobContext, Progress, Stage, Waits};
use engine::settings::{Limits, Settings};
use engine::stats::{Counts, Stats};
use engine::video::{Encoder, GpuFound, Skipped};
use serde_json::{Value, json};
use support::Pictures;
use tokio_util::sync::CancellationToken;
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
    /// Notified each time a job ends (`keep_awake(false)`).
    ended: tokio::sync::Notify,
}

impl Host for FakeHost {
    fn free_space(&self, _dir: &Path) -> std::io::Result<u64> {
        Ok(1 << 40)
    }
    fn keep_awake(&self, on: bool) {
        self.awake.lock().unwrap().push(on);
        if !on {
            self.ended.notify_one();
        }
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

/// `slow_webp` for a photograph of 600 by 400: the same bytes for each
/// pixel, so a few encodes still, each quick on a loaded machine.
fn slow_small_webp() -> Value {
    json!({ "maxWidth": 600, "maxHeight": 400, "maxBytes": 12_000, "format": "WEBP" })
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
            scratch_dir: self.dir.path().to_owned(),
            tools: support::tools(),
            check_in_every: Duration::from_millis(50),
            tools_present: ToolsPresent::always(),
        }
    }

    fn start(&self) -> Handle {
        self.start_checking_in(None)
    }

    /// The engine of this world, its check-ins made by `check_in` when given.
    fn start_checking_in(&self, check_in: Option<Arc<dyn CheckInCall>>) -> Handle {
        Engine::start_with(
            self.config(),
            self.host.clone(),
            Tuning {
                waits: waits(),
                check_in,
                job: None,
                gpu: GpuSearch::Found(None),
            },
        )
        .expect("the engine starts")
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
        let dir = self.dir.path().display().to_string();
        !support::children(&["thumbnail", &dir]).is_empty()
    }

    /// Waits until `h`'s job encodes. The listing of processes costs a
    /// PowerShell on Windows, a second of CPU that the tests running beside
    /// this one need, so it is asked only once the status says the download
    /// is over (a cheap wait), and then four times a second.
    async fn until_encoding(&self, h: &Handle, bound: Duration) {
        let started = Instant::now();
        until(h, bound, "the original downloaded", |s| {
            s.job.as_ref().is_some_and(|j| j.percent >= 10)
        })
        .await;
        while !self.encoding() {
            assert!(started.elapsed() < bound, "no encode within {bound:?}");
            tokio::time::sleep(Duration::from_millis(250)).await;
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
    let _encodes = support::alone().await;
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
    // The original is in the cache, and said so, once the encode is under way.
    // The stage turns at the end of the first encode of a 3000 by 2000 noise
    // picture, which a loaded Windows runner (the other tests encode at the
    // same time) has taken more than 30 seconds to finish.
    let s = until(&h, Duration::from_secs(90), "the encode under way", |s| {
        s.job.as_ref().is_some_and(|j| j.stage == Stage::Encoding)
    })
    .await;
    assert_eq!(s.cache_bytes, size);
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
    let _encodes = support::alone().await;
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
    let _encodes = support::alone().await;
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
    w.until_encoding(&h, Duration::from_secs(20)).await;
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
    let _encodes = support::alone().await;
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
        scratch_dir: dir.path().to_owned(),
        tools: support::tools(),
        check_in_every: Duration::from_secs(2),
        tools_present: ToolsPresent::always(),
    };
    let start = tokio::time::Instant::now();
    let h = Engine::start_with(
        config,
        Arc::new(FakeHost::default()),
        Tuning {
            waits: Waits::default(),
            check_in: Some(fake),
            job: None,
            gpu: GpuSearch::Found(None),
        },
    )
    .expect("the engine starts");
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
    let _encodes = support::alone().await;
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
    w.until_encoding(&h, Duration::from_secs(20)).await;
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
    let _encodes = support::alone().await;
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
    w.until_encoding(&h, Duration::from_secs(20)).await;
    // From the call of `stop`, the encode under way, to its return: the
    // encode killed, `work/` emptied and the loop ended.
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

/// The app's waits, and no search for a GPU: none is found.
fn no_gpu() -> Tuning {
    Tuning {
        gpu: GpuSearch::Found(None),
        ..Tuning::default()
    }
}

/// A config whose server is `server` and whose data directory is `data_dir`.
fn config_at(server: &str, data_dir: &Path) -> Config {
    Config {
        credentials: Credentials {
            server: Url::parse(server).unwrap(),
            key: KEY.into(),
            account: "ana".into(),
        },
        app_version: engine::VERSION.into(),
        data_dir: data_dir.to_owned(),
        scratch_dir: data_dir.to_owned(),
        tools: support::tools(),
        check_in_every: Duration::from_secs(2),
        tools_present: ToolsPresent::always(),
    }
}

/// A host whose volume of `scratch` (any folder under it) has `free` bytes
/// free, or cannot be asked while `free` is `u64::MAX`; every other volume
/// has plenty.
struct Volumes {
    scratch: PathBuf,
    free: std::sync::atomic::AtomicU64,
}

impl Volumes {
    fn new(scratch: &Path, free: u64) -> Volumes {
        Volumes {
            scratch: scratch.to_owned(),
            free: std::sync::atomic::AtomicU64::new(free),
        }
    }
}

impl Host for Volumes {
    fn free_space(&self, dir: &Path) -> std::io::Result<u64> {
        if !dir.starts_with(&self.scratch) {
            return Ok(1 << 40);
        }
        match self.free.load(Ordering::SeqCst) {
            u64::MAX => Err(std::io::Error::other("the volume cannot be asked")),
            free => Ok(free),
        }
    }
    fn keep_awake(&self, _on: bool) {}
}

#[tokio::test(flavor = "multi_thread")]
async fn the_scratch_folder_holds_the_originals_and_the_work() {
    let _encodes = support::alone().await;
    let w = world().await;
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path().join("lightkeeper-transcoder");
    let data = w.dir.path();
    // The settings are read from the data folder.
    let kept = r#"{"forceSoftware": true}"#;
    std::fs::write(data.join("settings.json"), kept).unwrap();
    let size = w.serve(&w.pics.flat(64, 48)).await;
    w.check_ins(move |n, _| answer((n == 0).then(|| job_json(1, size, small_webp())), false))
        .await;
    // The result waits for its upload until the work folder has been seen.
    w.away.store(true, Ordering::SeqCst);
    let h = Engine::start_with(
        Config {
            scratch_dir: root.clone(),
            ..w.config()
        },
        Arc::new(Volumes::new(scratch.path(), 1 << 40)),
        Tuning {
            waits: waits(),
            gpu: GpuSearch::Found(None),
            ..Tuning::default()
        },
    )
    .expect("the engine starts");
    let job = Uuid::from_u128(1).to_string();
    let result = root.join("work").join(&job).join("out.webp");
    let started = Instant::now();
    while !result.exists() {
        assert!(
            started.elapsed() < Duration::from_secs(30),
            "no result in the scratch folder's work folder"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        !data.join("work").exists(),
        "a work folder in the data folder"
    );
    w.away.store(false, Ordering::SeqCst);
    let s = until(&h, Duration::from_secs(30), "the job done", |s| {
        last_result(s) == Some("done")
    })
    .await;
    h.stop().await;

    assert_eq!(
        std::fs::metadata(root.join("originals").join(&job))
            .unwrap()
            .len(),
        size
    );
    assert_eq!(s.cache_bytes, size);
    assert!(s.force_software, "the settings of the data folder");
    // Nothing of the originals or the work in the data folder; its own
    // files stay there, and only there.
    for gone in ["originals", "work"] {
        assert!(!data.join(gone).exists(), "{gone} in the data folder");
    }
    assert!(data.join("lock").exists());
    assert_eq!(
        std::fs::read(data.join("settings.json")).unwrap(),
        kept.as_bytes()
    );
    let mut made: Vec<String> = std::fs::read_dir(&root)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    made.sort();
    assert_eq!(made, ["lock", "originals", "work"]);
    assert!(
        std::fs::read_dir(root.join("work"))
            .unwrap()
            .next()
            .is_none()
    );
}

/// A config of `w` whose scratch root is `root`, with no GPU search.
fn scratch_config(w: &World, root: &Path) -> Config {
    Config {
        scratch_dir: root.to_owned(),
        ..w.config()
    }
}

#[tokio::test]
async fn a_scratch_root_that_cannot_be_used_is_its_own_error() {
    let w = world().await;
    let scratch = tempfile::tempdir().unwrap();
    // `originals` that is a file, and `work` that is a file (it cannot be
    // emptied).
    for in_the_way in ["originals", "work"] {
        let root = scratch
            .path()
            .join(in_the_way)
            .join("lightkeeper-transcoder");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join(in_the_way), b"in the way").unwrap();
        let Err(error) = Engine::start_with(
            scratch_config(&w, &root),
            Arc::new(FakeHost::default()),
            no_gpu(),
        ) else {
            panic!("the engine started with {in_the_way} in the way");
        };
        assert!(
            matches!(error, StartError::ScratchUnusable(_)),
            "{in_the_way}: {error:?}"
        );
        let said = error.to_string();
        assert!(
            said.starts_with("The scratch folder cannot be used: "),
            "{said}"
        );
        assert!(!said.contains(&*scratch.path().to_string_lossy()), "{said}");
    }
    // The data folder's own failure is still the data folder's.
    let file = scratch.path().join("data");
    std::fs::write(&file, b"not a directory").unwrap();
    let error = Engine::start_with(
        config_at("http://127.0.0.1:9/", &file),
        Arc::new(FakeHost::default()),
        no_gpu(),
    )
    .err()
    .expect("refused");
    assert!(matches!(error, StartError::Unusable(_)), "{error:?}");
}

#[tokio::test]
async fn one_engine_at_a_time_on_a_scratch_folder() {
    let (one, two) = (world().await, world().await);
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path().join("lightkeeper-transcoder");
    let first = Engine::start_with(
        scratch_config(&one, &root),
        Arc::new(FakeHost::default()),
        no_gpu(),
    )
    .expect("the first starts");
    assert!(root.join("lock").is_file());
    // What the first engine's job has in `work/`, which a second must not touch.
    let held = root.join("work").join("in-hand");
    std::fs::create_dir_all(&held).unwrap();
    std::fs::write(held.join("out.webp"), b"half").unwrap();
    // Another data folder, the same scratch folder.
    let Err(error) = Engine::start_with(
        scratch_config(&two, &root),
        Arc::new(FakeHost::default()),
        no_gpu(),
    ) else {
        panic!("a second engine started on the same scratch folder");
    };
    assert!(matches!(error, StartError::ScratchInUse), "{error:?}");
    assert_eq!(
        error.to_string(),
        "Another copy of the app is already using this scratch folder."
    );
    assert_eq!(std::fs::read(held.join("out.webp")).unwrap(), b"half");
    first.stop().await;
    Engine::start_with(
        scratch_config(&two, &root),
        Arc::new(FakeHost::default()),
        no_gpu(),
    )
    .expect("a second starts once the first has stopped")
    .stop()
    .await;
}

/// The look at the scratch folder before each check-in only looks: an idle
/// engine writes nothing there (an external disk may spin down, and a full
/// one is no reason to stop).
#[tokio::test(flavor = "multi_thread")]
async fn the_look_before_a_check_in_writes_nothing() {
    let w = world().await;
    w.check_ins(|_, _| answer(None, false)).await;
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path().join("lightkeeper-transcoder");
    let h = Engine::start_with(scratch_config(&w, &root), w.host.clone(), no_gpu())
        .expect("the engine starts");
    until(&h, Duration::from_secs(5), "the first check-in", |s| {
        s.name.is_some()
    })
    .await;
    let touched = || {
        std::fs::metadata(root.join("work"))
            .unwrap()
            .modified()
            .unwrap()
    };
    let before = touched();
    let asked = w.check_in_bodies().await.len();
    // Four more check-ins, however loaded the machine is.
    let limit = tokio::time::Instant::now() + Duration::from_secs(10);
    while w.check_in_bodies().await.len() < asked + 4 {
        assert!(tokio::time::Instant::now() < limit, "check-ins go on");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(touched(), before, "something was written in work");
    assert!(
        std::fs::read_dir(root.join("work"))
            .unwrap()
            .next()
            .is_none()
    );
    h.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_scratch_folder_that_goes_away_stops_the_asking() {
    let w = world().await;
    let size = w.serve(&w.pics.flat(64, 48)).await;
    let offer = Arc::new(AtomicBool::new(false));
    w.check_ins({
        let offer = offer.clone();
        move |_, _| {
            answer(
                offer
                    .load(Ordering::SeqCst)
                    .then(|| job_json(1, size, small_webp())),
                false,
            )
        }
    })
    .await;
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path().join("lightkeeper-transcoder");
    let h = Engine::start_with(
        scratch_config(&w, &root),
        w.host.clone(),
        Tuning {
            waits: waits(),
            ..no_gpu()
        },
    )
    .expect("the engine starts");
    let s = until(&h, Duration::from_secs(5), "the first check-in", |s| {
        s.name.is_some()
    })
    .await;
    assert!(!s.scratch_missing);
    assert_eq!(serde_json::to_value(&s).unwrap()["scratchMissing"], false);

    // Its `work` gone (as with a drive pulled out): no further check-in,
    // no job taken, none failed, and the status says so.
    std::fs::remove_dir_all(root.join("work")).unwrap();
    std::fs::write(root.join("work"), b"in the way").unwrap();
    let s = until(
        &h,
        Duration::from_secs(5),
        "the scratch folder missing",
        |s| s.scratch_missing,
    )
    .await;
    assert_eq!(serde_json::to_value(&s).unwrap()["scratchMissing"], true);
    tokio::time::sleep(Duration::from_millis(100)).await;
    let asked = w.check_in_bodies().await.len();
    offer.store(true, Ordering::SeqCst);
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(w.check_in_bodies().await.len(), asked, "no check-in");
    assert!(w.job_requests("source").await.is_empty(), "a job was taken");
    assert!(w.job_requests("fail").await.is_empty(), "a job was failed");
    let s = h.status().borrow().clone();
    assert!(s.scratch_missing && s.job.is_none() && s.recent.is_empty());
    // The engine still stops at once when asked.
    assert!(h.stop_if_idle().await);
    h.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn status_says_the_free_space_of_the_scratch_folder() {
    let w = world().await;
    w.check_ins(|_, _| answer(None, false)).await;
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path().join("lightkeeper-transcoder");
    let host = Arc::new(Volumes::new(scratch.path(), 123_456_789));
    let h = Engine::start_with(
        Config {
            scratch_dir: root.clone(),
            ..w.config()
        },
        host.clone(),
        no_gpu(),
    )
    .expect("the engine starts");
    let s = until(&h, Duration::from_secs(5), "online", |s| {
        s.connection == Connection::Online
    })
    .await;
    // The scratch folder's volume, not the data folder's.
    assert_eq!(s.scratch_free_bytes, Some(123_456_789));
    let drawn = serde_json::to_value(&s).unwrap();
    assert_eq!(drawn["scratchFreeBytes"], 123_456_789);

    // Asked again where the size of the cache is.
    host.free.store(42, Ordering::SeqCst);
    assert_eq!(h.clear_cache().await, 0);
    until(&h, Duration::from_secs(5), "the new free space", |s| {
        s.scratch_free_bytes == Some(42)
    })
    .await;
    h.stop().await;

    // A volume that cannot be asked: nothing is said.
    host.free.store(u64::MAX, Ordering::SeqCst);
    let h = Engine::start_with(
        Config {
            scratch_dir: root,
            ..w.config()
        },
        host,
        no_gpu(),
    )
    .expect("the engine starts");
    let s = h.status().borrow().clone();
    assert_eq!(s.scratch_free_bytes, None);
    assert_eq!(
        serde_json::to_value(&s).unwrap()["scratchFreeBytes"],
        Value::Null
    );
    h.stop().await;
}

#[tokio::test]
async fn a_data_directory_that_cannot_be_used_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let tasks = || {
        tokio::runtime::Handle::current()
            .metrics()
            .num_alive_tasks()
    };
    let before = tasks();

    // A plain file where the data directory should be: no `originals/`.
    let file = dir.path().join("data");
    std::fs::write(&file, b"not a directory").unwrap();
    // A plain file where `work/` should be: it cannot be emptied.
    let data = dir.path().join("data-with-a-file-for-work");
    std::fs::create_dir(&data).unwrap();
    std::fs::write(data.join("work"), b"not a directory").unwrap();

    for data_dir in [&file, &data] {
        let config = config_at("http://127.0.0.1:9/", data_dir);
        let Err(error) = Engine::start(config, Arc::new(FakeHost::default())) else {
            panic!("the engine started on {data_dir:?}");
        };
        let said = error.to_string();
        let sentence = "The app's data directory cannot be used: ";
        assert!(said.starts_with(sentence), "{said}");
        assert!(said.len() > sentence.len(), "the system's reason: {said}");
        assert!(!said.contains(&*dir.path().to_string_lossy()), "{said}");
        assert_eq!(tasks(), before, "a task was left running");
    }
}

#[tokio::test]
async fn one_engine_at_a_time_on_a_data_directory() {
    let dir = tempfile::tempdir().unwrap();
    let config = || config_at("http://127.0.0.1:9/", dir.path());
    let first = Engine::start_with(config(), Arc::new(FakeHost::default()), no_gpu())
        .expect("the first starts");

    // What the first engine's job has in `work/`, which a second must not touch.
    let held = dir.path().join("work").join("in-hand");
    std::fs::create_dir_all(&held).unwrap();
    std::fs::write(held.join("out.webp"), b"half").unwrap();
    let Err(error) = Engine::start_with(config(), Arc::new(FakeHost::default()), no_gpu()) else {
        panic!("a second engine started on the same data directory");
    };
    assert_eq!(
        error.to_string(),
        "Another copy of the app is already using this data folder."
    );
    assert_eq!(std::fs::read(held.join("out.webp")).unwrap(), b"half");

    first.stop().await;
    let again = Engine::start_with(config(), Arc::new(FakeHost::default()), no_gpu())
        .expect("an engine starts once the first has stopped");
    assert!(!held.exists(), "a new engine empties `work/`");
    // Dropped, the handle frees the directory too, once its loop has ended.
    drop(again);
    tokio::task::yield_now().await;
    Engine::start_with(config(), Arc::new(FakeHost::default()), no_gpu())
        .expect("an engine starts once a dropped one has ended")
        .stop()
        .await;
}

/// A check-in that hands out job 1, holds the first answer to a check-in that
/// names it until it has ended, and then answers `cancelled` with job 2.
struct LateCancel {
    calls: AtomicUsize,
    held: AtomicBool,
    host: Arc<FakeHost>,
    size: u64,
}

impl CheckInCall for LateCancel {
    fn check_in<'a>(&'a self, body: &'a CheckIn) -> CheckInFuture<'a> {
        Box::pin(async move {
            let job = |id| serde_json::from_value(job_json(id, self.size, small_webp())).unwrap();
            let answer = |cancelled, job| CheckInAnswer {
                name: NAME.into(),
                cancelled,
                job,
            };
            if self.calls.fetch_add(1, Ordering::SeqCst) == 0 {
                let mut first: Job = job(1);
                first.settings = slow_small_webp();
                return Ok(answer(false, Some(first)));
            }
            let names_the_first = body
                .job
                .as_ref()
                .is_some_and(|j| j.id == Uuid::from_u128(1));
            if names_the_first && !self.held.swap(true, Ordering::SeqCst) {
                self.host.ended.notified().await;
                return Ok(answer(true, Some(job(2))));
            }
            Ok(answer(false, None))
        })
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_late_cancel_spares_the_next_job() {
    let _encodes = support::alone().await;
    let w = world().await;
    let size = w.serve(&w.pics.photo(600, 400)).await;
    let fake = Arc::new(LateCancel {
        calls: AtomicUsize::new(0),
        held: AtomicBool::new(false),
        host: w.host.clone(),
        size,
    });
    let h = w.start_checking_in(Some(fake.clone()));
    let s = until(&h, Duration::from_secs(60), "both jobs ended", |s| {
        s.recent.len() >= 2
    })
    .await;
    h.stop().await;
    assert!(fake.held.load(Ordering::SeqCst), "no check-in named job 1");
    let results: Vec<&str> = s.recent.iter().map(|f| f.result.as_str()).collect();
    assert_eq!(results, ["done", "done"], "{:?}", s.recent);
    let done: Vec<Uuid> = w.job_requests("done").await.iter().map(job_of).collect();
    assert_eq!(done, [Uuid::from_u128(1), Uuid::from_u128(2)]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dropped_handle_ends_the_job() {
    let _encodes = support::alone().await;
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
    w.until_encoding(&h, Duration::from_secs(20)).await;
    drop(h);
    // From the drop, the encode under way, to `work/` emptied and the job's end said.
    let started = Instant::now();
    while !w.work_files().is_empty() || w.host.awake().len() < 2 {
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "the job goes on after the drop: {:?}",
            w.work_files()
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(!w.encoding(), "the encode still runs");
    assert!(w.reports().await.is_empty(), "{:?}", w.reports().await);
    assert_eq!(w.host.awake(), [true, false]);
}

/// Answers each check-in, by its number from 0, with what the script says.
struct Scripted {
    calls: AtomicUsize,
    script: Box<dyn Fn(usize) -> CheckInAnswer + Send + Sync>,
}

impl CheckInCall for Scripted {
    fn check_in<'a>(&'a self, _body: &'a CheckIn) -> CheckInFuture<'a> {
        let n = self.calls.fetch_add(1, Ordering::SeqCst);
        let answer = (self.script)(n);
        Box::pin(async move { Ok(answer) })
    }
}

#[tokio::test(start_paused = true)]
async fn the_hourly_sweep_keeps_the_original_in_use() {
    let dir = tempfile::tempdir().unwrap();
    let originals = dir.path().join("originals");
    std::fs::create_dir_all(&originals).unwrap();
    let (old, held) = (Uuid::from_u128(50), Uuid::from_u128(60));
    std::fs::write(originals.join(old.to_string()), vec![0u8; 1000]).unwrap();
    std::fs::write(originals.join(held.to_string()), vec![0u8; 2000]).unwrap();
    // A video job on `held` whose settings cannot be read: it fails at once,
    // and its `fail` goes to an address that cannot hold a route, so it fails
    // at once too, with no socket, and is tried again for as long as the job
    // is in hand.
    let video = Job {
        id: Uuid::from_u128(1),
        kind: Kind::Video,
        recipe_name: "web".into(),
        settings: json!({}),
        asset: Asset {
            id: Uuid::from_u128(7),
            name: "a.mov".into(),
            size: 2000,
            content_type: "video/quicktime".into(),
            object_id: held,
        },
    };
    let fake = Arc::new(Scripted {
        calls: AtomicUsize::new(0),
        script: Box::new(move |n| CheckInAnswer {
            name: NAME.into(),
            cancelled: false,
            job: (n == 0).then(|| video.clone()),
        }),
    });
    let h = Engine::start_with(
        config_at("data:,nowhere", dir.path()),
        Arc::new(FakeHost::default()),
        Tuning {
            waits: Waits::default(),
            check_in: Some(fake),
            job: None,
            gpu: GpuSearch::Found(None),
        },
    )
    .expect("the engine starts");
    let s = until(&h, Duration::from_secs(10), "the video in hand", |s| {
        s.job.is_some()
    })
    .await;
    assert_eq!(s.cache_bytes, 3000, "the sweep at start keeps what is new");

    let eight_days_ago = std::time::SystemTime::now() - Duration::from_secs(8 * 24 * 60 * 60);
    for object in [old, held] {
        let file = std::fs::File::options()
            .write(true)
            .open(originals.join(object.to_string()))
            .unwrap();
        file.set_modified(eight_days_ago).unwrap();
    }
    tokio::time::sleep(Duration::from_secs(60 * 60 + 1)).await;

    let s = h.status().borrow().clone();
    assert!(
        !originals.join(old.to_string()).exists(),
        "the old original stays"
    );
    assert!(
        originals.join(held.to_string()).exists(),
        "the original in use went"
    );
    assert_eq!(s.cache_bytes, 2000);
    assert!(s.job.is_some(), "the job in hand ended");
    h.stop().await;
}

/// A check-in that tells the time of each call and offers what `offer` says
/// for its number, from 0.
struct Offers {
    calls: AtomicUsize,
    seen: tokio::sync::mpsc::UnboundedSender<tokio::time::Instant>,
    offer: Box<dyn Fn(usize) -> Option<Job> + Send + Sync>,
}

impl CheckInCall for Offers {
    fn check_in<'a>(&'a self, _body: &'a CheckIn) -> CheckInFuture<'a> {
        let n = self.calls.fetch_add(1, Ordering::SeqCst);
        let _ = self.seen.send(tokio::time::Instant::now());
        let job = (self.offer)(n);
        Box::pin(async move {
            Ok(CheckInAnswer {
                name: NAME.into(),
                cancelled: false,
                job,
            })
        })
    }
}

/// A job that ends at once with `outcome`, or, with none, panics as a fault
/// of the app's would, after leaving a file in its work directory.
struct Ends(Option<engine::job::Outcome>);

impl JobCall for Ends {
    fn run<'a>(
        &'a self,
        ctx: &'a JobContext,
        job: &'a Job,
        _progress: &'a Progress,
        _cancel: &'a CancellationToken,
        _waits: &'a Waits,
    ) -> JobFuture<'a> {
        Box::pin(async move {
            match &self.0 {
                Some(outcome) => outcome.clone(),
                None => {
                    let work = ctx.work_dir.join(job.id.to_string());
                    std::fs::create_dir_all(&work).unwrap();
                    std::fs::write(work.join("next.webp"), b"half").unwrap();
                    // Unwinds without the panic hook, so the test's output stays clean.
                    std::panic::resume_unwind(Box::new("a fault of the app"))
                }
            }
        })
    }
}

fn a_job(id: u128) -> Job {
    serde_json::from_value(job_json(id, 10, small_webp())).unwrap()
}

/// `source` answering 404 while the job is still the app's (an original that
/// is not stored) ends the job with no word to the server, which then hands
/// it out again at once. Each time it comes back the loop waits longer before
/// the next check-in, as for a server that is away; another job resets it.
#[tokio::test(start_paused = true)]
async fn a_job_that_ended_unreported_is_taken_again_more_slowly() {
    let dir = tempfile::tempdir().unwrap();
    let (seen, mut calls) = tokio::sync::mpsc::unbounded_channel();
    let fake = Arc::new(Offers {
        calls: AtomicUsize::new(0),
        seen,
        offer: Box::new(|n| Some(a_job(if n == 7 { 2 } else { 1 }))),
    });
    let h = Engine::start_with(
        config_at("http://127.0.0.1:9/", dir.path()),
        Arc::new(FakeHost::default()),
        Tuning {
            waits: Waits::default(),
            check_in: Some(fake),
            job: Some(Arc::new(Ends(Some(engine::job::Outcome::Gone)))),
            gpu: GpuSearch::Found(None),
        },
    )
    .expect("the engine starts");
    let mut at = Vec::new();
    for _ in 0..11 {
        let call = tokio::time::timeout(Duration::from_secs(600), calls.recv());
        at.push(call.await.expect("a check-in").unwrap());
    }
    let gaps: Vec<u64> = at.windows(2).map(|p| (p[1] - p[0]).as_secs()).collect();
    // Job 1's first end is not yet known to come back: the next check-in goes
    // at once. Job 2 (the eighth offer) resets the waits, and job 1 after it
    // starts over.
    assert_eq!(gaps, [0, 5, 10, 20, 40, 60, 60, 0, 0, 5]);
    let s = h.status().borrow().clone();
    assert!(s.recent.iter().all(|f| f.result == "cancelled"), "{s:?}");
    h.stop().await;

    // A job that ends reported, offered again, is taken again at once.
    let dir = tempfile::tempdir().unwrap();
    let (seen, mut calls) = tokio::sync::mpsc::unbounded_channel();
    let fake = Arc::new(Offers {
        calls: AtomicUsize::new(0),
        seen,
        offer: Box::new(|_| Some(a_job(1))),
    });
    let failed = engine::job::Outcome::Failed {
        reason: "encoder_error".into(),
        detail: "vips said no".into(),
        reported: true,
    };
    let h = Engine::start_with(
        config_at("http://127.0.0.1:9/", dir.path()),
        Arc::new(FakeHost::default()),
        Tuning {
            waits: Waits::default(),
            check_in: Some(fake),
            job: Some(Arc::new(Ends(Some(failed)))),
            gpu: GpuSearch::Found(None),
        },
    )
    .expect("the engine starts");
    let mut at = Vec::new();
    for _ in 0..4 {
        let call = tokio::time::timeout(Duration::from_secs(600), calls.recv());
        at.push(call.await.expect("a check-in").unwrap());
    }
    let gaps: Vec<u64> = at.windows(2).map(|p| (p[1] - p[0]).as_secs()).collect();
    assert_eq!(gaps, [0, 0, 0]);
    h.stop().await;
}

/// A job whose task panics is reported with one `fail`, its work directory
/// removed, and the screens say it failed.
#[tokio::test(flavor = "multi_thread")]
async fn a_lost_job_is_reported() {
    let w = world().await;
    w.job_route("fail", ResponseTemplate::new(204)).await;
    w.check_ins(|n, _| {
        if n == 0 {
            answer(Some(job_json(1, 10, small_webp())), false)
        } else {
            answer(None, false)
        }
    })
    .await;
    let h = Engine::start_with(
        w.config(),
        w.host.clone(),
        Tuning {
            waits: waits(),
            check_in: None,
            job: Some(Arc::new(Ends(None))),
            gpu: GpuSearch::Found(None),
        },
    )
    .expect("the engine starts");
    let s = until(&h, Duration::from_secs(5), "the job failed", |s| {
        !s.recent.is_empty()
    })
    .await;
    assert_eq!(last_result(&s), Some("failed"), "{:?}", s.recent);
    assert_eq!(s.recent[0].reason.as_deref(), Some("encoder_error"));
    assert_eq!(
        s.recent[0].detail.as_deref(),
        Some("the job stopped unexpectedly")
    );
    // Check-ins go on after it; still one `fail`.
    let after = w.check_in_bodies().await.len();
    while w.check_in_bodies().await.len() < after + 2 {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    h.stop().await;
    let fails = w.job_requests("fail").await;
    assert_eq!(fails.len(), 1);
    assert_eq!(job_of(&fails[0]), Uuid::from_u128(1));
    assert_eq!(
        body_of(&fails[0]),
        json!({ "reason": "encoder_error", "detail": "the job stopped unexpectedly" })
    );
    assert!(w.work_files().is_empty(), "{:?}", w.work_files());
    assert_eq!(w.host.awake(), [true, false]);
}

#[tokio::test(flavor = "multi_thread")]
async fn status_says_the_gpu() {
    let w = world().await;
    w.check_ins(|_, _| answer(None, false)).await;
    // Saved by an earlier run.
    engine::settings::save(
        w.dir.path(),
        &Settings {
            force_software: true,
            ..Settings::default()
        },
    )
    .unwrap();
    let h = Engine::start_with(
        w.config(),
        w.host.clone(),
        Tuning {
            waits: waits(),
            gpu: GpuSearch::Found(Some(Encoder::Nvenc)),
            ..Tuning::default()
        },
    )
    .expect("the engine starts");
    let s = until(&h, Duration::from_secs(5), "online", |s| {
        s.connection == Connection::Online
    })
    .await;
    assert_eq!(s.gpu.as_deref(), Some("NVENC"));
    assert!(!s.looking_for_gpu);
    assert!(s.force_software);
    let shown = serde_json::to_value(&s).unwrap();
    assert_eq!(shown["gpu"], "NVENC");
    assert_eq!(shown["lookingForGpu"], false);
    assert_eq!(shown["forceSoftware"], true);
    assert_eq!(shown["gpuSkipped"], json!([]));

    h.set_force_software(false);
    let s = until(&h, Duration::from_secs(5), "the switch off", |s| {
        !s.force_software
    })
    .await;
    assert_eq!(s.gpu.as_deref(), Some("NVENC"));
    // Two more check-ins after the switch, which say the GPU all the same.
    let after = w.check_in_bodies().await.len();
    let started = Instant::now();
    while w.check_in_bodies().await.len() < after + 2 {
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "check-ins stopped"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    h.stop().await;
    let bodies = w.check_in_bodies().await;
    assert!(
        bodies.iter().all(|b| b["gpuEncoder"] == "NVENC"),
        "{bodies:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn status_says_why_a_gpu_is_not_used() {
    let w = world().await;
    w.check_ins(|_, _| answer(None, false)).await;
    // The switch on changes nothing of it: it is about the PC.
    engine::settings::save(
        w.dir.path(),
        &Settings {
            force_software: true,
            ..Settings::default()
        },
    )
    .unwrap();
    let skipped = vec![
        Skipped {
            name: "NVENC".to_owned(),
            reason: "The minimum required Nvidia driver for nvenc is 610.00 or newer".to_owned(),
        },
        Skipped {
            name: "Quick Sync".to_owned(),
            reason: "Error creating a MFX session: -9.".to_owned(),
        },
    ];
    let h = Engine::start_with(
        w.config(),
        w.host.clone(),
        Tuning {
            waits: waits(),
            gpu: GpuSearch::Answered(GpuFound {
                encoder: Some(Encoder::Amf),
                skipped: skipped.clone(),
            }),
            ..Tuning::default()
        },
    )
    .expect("the engine starts");
    let s = until(&h, Duration::from_secs(5), "online", |s| {
        s.connection == Connection::Online
    })
    .await;
    h.stop().await;
    assert_eq!(s.gpu.as_deref(), Some("AMF"));
    assert_eq!(s.gpu_skipped, skipped);
    let shown = serde_json::to_value(&s).unwrap();
    assert_eq!(
        shown["gpuSkipped"],
        json!([
            { "name": "NVENC", "reason": "The minimum required Nvidia driver for nvenc is 610.00 or newer" },
            { "name": "Quick Sync", "reason": "Error creating a MFX session: -9." },
        ])
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn stop_ends_the_gpu_search() {
    let w = world().await;
    w.check_ins(|_, _| answer(None, false)).await;
    let start = || {
        Engine::start_with(
            w.config(),
            w.host.clone(),
            Tuning {
                waits: waits(),
                gpu: GpuSearch::Never,
                ..Tuning::default()
            },
        )
        .expect("the engine starts")
    };
    let h = start();
    tokio::time::sleep(Duration::from_millis(200)).await;
    // No check-in before the search has ended: the status says so.
    let s = h.status().borrow().clone();
    assert_eq!(s.connection, Connection::Connecting);
    assert_eq!(s.gpu, None);
    assert!(s.looking_for_gpu);
    assert!(s.gpu_skipped.is_empty());
    assert!(w.check_in_bodies().await.is_empty());
    // A command is still served meanwhile.
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(1), h.clear_cache())
            .await
            .expect("served during the search"),
        0
    );
    tokio::time::timeout(Duration::from_secs(1), h.stop())
        .await
        .expect("stop ends the search at once");
    // Dropped, the handle ends it too and frees the data directory.
    drop(start());
    let started = Instant::now();
    loop {
        match Engine::start_with(w.config(), w.host.clone(), no_gpu()) {
            Ok(h) => {
                h.stop().await;
                break;
            }
            Err(_) if started.elapsed() < Duration::from_secs(2) => {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            Err(e) => panic!("the dropped engine still holds its directory: {e}"),
        }
    }
    assert!(
        w.check_in_bodies()
            .await
            .iter()
            .all(|b| b["gpuEncoder"].is_null())
    );
}

/// A video job that ends at once, done by `encoder`; with `gpu_failed`, its
/// GPU run failed first and it was made in software.
struct Video {
    encoder: Encoder,
    gpu_failed: bool,
}

impl JobCall for Video {
    fn run<'a>(
        &'a self,
        ctx: &'a JobContext,
        _job: &'a Job,
        _progress: &'a Progress,
        _cancel: &'a CancellationToken,
        _waits: &'a Waits,
    ) -> JobFuture<'a> {
        Box::pin(async move {
            if self.gpu_failed {
                ctx.encoders.gpu_ended(false);
            }
            engine::job::Outcome::Done {
                encoder: Some(self.encoder),
                variant_bytes: 10,
            }
        })
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn recent_says_which_encoder_made_a_video() {
    let w = world().await;
    w.check_ins(|n, _| {
        if n < 4 {
            answer(Some(job_json(n as u128 + 1, 10, small_webp())), false)
        } else {
            answer(None, false)
        }
    })
    .await;
    let start = |job: Arc<dyn JobCall>| {
        Engine::start_with(
            w.config(),
            w.host.clone(),
            Tuning {
                waits: waits(),
                check_in: None,
                job: Some(job),
                gpu: GpuSearch::Found(Some(Encoder::Nvenc)),
            },
        )
        .expect("the engine starts")
    };

    // Made on the GPU: its name.
    let h = start(Arc::new(Video {
        encoder: Encoder::Nvenc,
        gpu_failed: false,
    }));
    let s = until(&h, Duration::from_secs(5), "a job done", |s| {
        !s.recent.is_empty()
    })
    .await;
    assert_eq!(s.recent[0].encoder.as_deref(), Some("NVENC"));
    let shown = serde_json::to_value(&s).unwrap();
    assert_eq!(shown["recent"][0]["encoder"], "NVENC");
    assert_eq!(shown["gpuGivenUp"], false);
    h.stop().await;

    // An image says none: the field is absent.
    let w2 = world().await;
    w2.check_ins(|n, _| {
        if n == 0 {
            answer(Some(job_json(1, 10, small_webp())), false)
        } else {
            answer(None, false)
        }
    })
    .await;
    let h = Engine::start_with(
        w2.config(),
        w2.host.clone(),
        Tuning {
            waits: waits(),
            check_in: None,
            job: Some(Arc::new(Ends(Some(engine::job::Outcome::Done {
                encoder: None,
                variant_bytes: 10,
            })))),
            gpu: GpuSearch::Found(None),
        },
    )
    .expect("the engine starts");
    let s = until(&h, Duration::from_secs(5), "a job done", |s| {
        !s.recent.is_empty()
    })
    .await;
    let shown = serde_json::to_value(&s).unwrap();
    assert_eq!(shown["recent"][0]["result"], "done");
    assert!(shown["recent"][0].get("encoder").is_none(), "{shown}");
    h.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_gpu_that_fails_its_count_in_a_row_is_not_used_again() {
    let w = world().await;
    // Set on this device: three failures in a row.
    engine::settings::save(
        w.dir.path(),
        &Settings {
            limits: Limits {
                gpu_failures: Some(3),
                ..Limits::default()
            },
            ..Settings::default()
        },
    )
    .unwrap();
    w.check_ins(|n, _| {
        if n < 3 {
            answer(Some(job_json(n as u128 + 1, 10, small_webp())), false)
        } else {
            answer(None, false)
        }
    })
    .await;
    let h = Engine::start_with(
        w.config(),
        w.host.clone(),
        Tuning {
            waits: waits(),
            check_in: None,
            job: Some(Arc::new(Video {
                encoder: Encoder::Software,
                gpu_failed: true,
            })),
            gpu: GpuSearch::Found(Some(Encoder::Nvenc)),
        },
    )
    .expect("the engine starts");
    let s = until(&h, Duration::from_secs(5), "three jobs done", |s| {
        s.recent.len() == 3
    })
    .await;
    assert!(
        s.recent
            .iter()
            .all(|f| f.encoder.as_deref() == Some("software")),
        "{:?}",
        s.recent
    );
    let s = until(&h, Duration::from_secs(5), "the GPU given up", |s| {
        s.gpu_given_up
    })
    .await;
    // What was found is still named, on the screen and in each check-in.
    assert_eq!(s.gpu.as_deref(), Some("NVENC"));
    let shown = serde_json::to_value(&s).unwrap();
    assert_eq!(shown["gpuGivenUp"], true);
    let after = w.check_in_bodies().await.len();
    let started = Instant::now();
    while w.check_in_bodies().await.len() < after + 1 {
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "check-ins stopped"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    h.stop().await;
    let bodies = w.check_in_bodies().await;
    assert_eq!(bodies.last().unwrap()["gpuEncoder"], "NVENC");
}

#[tokio::test(flavor = "multi_thread")]
async fn status_says_the_limits() {
    let w = world().await;
    w.check_ins(|n, _| {
        if n < 2 {
            answer(Some(job_json(n as u128 + 1, 10, small_webp())), false)
        } else {
            answer(None, false)
        }
    })
    .await;
    let h = Engine::start_with(
        w.config(),
        w.host.clone(),
        Tuning {
            waits: waits(),
            check_in: None,
            job: Some(Arc::new(Video {
                encoder: Encoder::Software,
                gpu_failed: true,
            })),
            gpu: GpuSearch::Found(Some(Encoder::Nvenc)),
        },
    )
    .expect("the engine starts");
    // None at first: the status has no value, and two failures in a row do
    // not give the GPU up.
    let s = until(&h, Duration::from_secs(5), "two jobs done", |s| {
        s.recent.len() == 2
    })
    .await;
    assert_eq!(s.limits, Limits::default());
    assert!(!s.gpu_given_up);
    let shown = serde_json::to_value(&s).unwrap();
    assert_eq!(shown["limits"], json!({}));

    // Set, the status says them, and a count already reached gives the GPU up.
    let limits = Limits {
        max_megapixels: Some(40),
        image_minutes: Some(5),
        video_hours: Some(6),
        quiet_minutes: Some(7),
        gpu_failures: Some(2),
    };
    h.set_limits(limits);
    let s = until(&h, Duration::from_secs(5), "the limits", |s| {
        s.limits == limits
    })
    .await;
    assert!(s.gpu_given_up);
    let shown = serde_json::to_value(&s).unwrap();
    assert_eq!(
        shown["limits"],
        json!({
            "maxMegapixels": 40, "imageMinutes": 5, "videoHours": 6,
            "quietMinutes": 7, "gpuFailures": 2,
        })
    );
    // Emptied again: no limit, and the GPU is used again.
    h.set_limits(Limits::default());
    let s = until(&h, Duration::from_secs(5), "no limits", |s| {
        s.limits == Limits::default()
    })
    .await;
    assert!(!s.gpu_given_up);
    h.stop().await;

    // A start reads them from the file.
    engine::settings::save(
        w.dir.path(),
        &Settings {
            limits,
            ..Settings::default()
        },
    )
    .unwrap();
    let h = Engine::start_with(w.config(), w.host.clone(), no_gpu()).expect("the engine starts");
    assert_eq!(h.status().borrow().limits, limits);
    h.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_tool_that_vanishes_stops_the_asking() {
    let w = world().await;
    w.check_ins(|_, _| answer(None, false)).await;
    let present = Arc::new(AtomicBool::new(true));
    let mut config = w.config();
    config.tools_present = ToolsPresent::new({
        let present = present.clone();
        move || present.load(Ordering::SeqCst)
    });
    let h = Engine::start_with(
        config,
        w.host.clone(),
        Tuning {
            waits: waits(),
            ..no_gpu()
        },
    )
    .expect("the engine starts");
    let s = until(&h, Duration::from_secs(5), "the first check-in", |s| {
        s.name.is_some()
    })
    .await;
    assert!(!s.tools_missing);
    let shown: Value = serde_json::to_value(&s).unwrap();
    assert_eq!(shown["toolsMissing"], false);

    // Gone: no further check-in, and the status says so.
    present.store(false, Ordering::SeqCst);
    let s = until(&h, Duration::from_secs(5), "the tools missing", |s| {
        s.tools_missing
    })
    .await;
    let shown: Value = serde_json::to_value(&s).unwrap();
    assert_eq!(shown["toolsMissing"], true);
    // A check-in sent just before the tools went may still be answered.
    tokio::time::sleep(Duration::from_millis(100)).await;
    let asked = w.check_in_bodies().await.len();
    // Ten times the check-ins' interval.
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(w.check_in_bodies().await.len(), asked, "no check-in");
    assert!(h.status().borrow().tools_missing);

    // Back: the check-ins resume.
    present.store(true, Ordering::SeqCst);
    until(&h, Duration::from_secs(5), "the tools back", |s| {
        !s.tools_missing
    })
    .await;
    let started = Instant::now();
    while w.check_in_bodies().await.len() < asked + 2 {
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "check-ins resume"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    h.stop().await;
}

// `stop_if_idle`, with check-ins the test answers itself: each one sent
// hands the test the sender of its answer, and the engine waits for it.

type Reply = Result<CheckInAnswer, ApiError>;

/// Check-ins held until the test answers them.
struct Held {
    out: tokio::sync::mpsc::UnboundedSender<tokio::sync::oneshot::Sender<Reply>>,
}

impl CheckInCall for Held {
    fn check_in<'a>(&'a self, _body: &'a CheckIn) -> CheckInFuture<'a> {
        let (reply, answer) = tokio::sync::oneshot::channel();
        let _ = self.out.send(reply);
        Box::pin(async move {
            answer
                .await
                .unwrap_or_else(|_| Err(ApiError::Unreachable("the test went".into())))
        })
    }
}

/// A job that runs until it is cancelled.
struct UntilCancelled;

impl JobCall for UntilCancelled {
    fn run<'a>(
        &'a self,
        _ctx: &'a JobContext,
        _job: &'a Job,
        _progress: &'a Progress,
        cancel: &'a CancellationToken,
        _waits: &'a Waits,
    ) -> JobFuture<'a> {
        Box::pin(async move {
            cancel.cancelled().await;
            engine::job::Outcome::Cancelled
        })
    }
}

/// An engine whose check-ins the test answers, a minute apart once answered;
/// answers it and the receiver of its check-ins.
fn held_engine(
    dir: &Path,
    gpu: GpuSearch,
) -> (
    Handle,
    tokio::sync::mpsc::UnboundedReceiver<tokio::sync::oneshot::Sender<Reply>>,
) {
    let (out, check_ins) = tokio::sync::mpsc::unbounded_channel();
    let mut config = config_at("http://127.0.0.1:9/", dir);
    config.check_in_every = Duration::from_secs(60);
    let h = Engine::start_with(
        config,
        Arc::new(FakeHost::default()),
        Tuning {
            waits: waits(),
            check_in: Some(Arc::new(Held { out })),
            job: Some(Arc::new(UntilCancelled)),
            gpu,
        },
    )
    .expect("the engine starts");
    (h, check_ins)
}

/// The next check-in sent, within a generous bound.
async fn next_check_in(
    check_ins: &mut tokio::sync::mpsc::UnboundedReceiver<tokio::sync::oneshot::Sender<Reply>>,
) -> tokio::sync::oneshot::Sender<Reply> {
    tokio::time::timeout(Duration::from_secs(10), check_ins.recv())
        .await
        .expect("a check-in within 10 seconds")
        .expect("the engine runs")
}

fn nothing() -> Reply {
    Ok(CheckInAnswer {
        name: NAME.into(),
        cancelled: false,
        job: None,
    })
}

/// `stop_if_idle` asked while a check-in is out: it waits for the answer
/// (no check-in is sent meanwhile), then answers what `answer` brings.
async fn stop_with_a_check_in_out(answer: Reply) -> (Handle, bool) {
    let dir = tempfile::tempdir().unwrap();
    let (h, mut check_ins) = held_engine(dir.path(), GpuSearch::Found(None));
    let out = next_check_in(&mut check_ins).await;
    let h = Arc::new(h);
    let stopping = tokio::spawn({
        let h = h.clone();
        async move { h.stop_if_idle().await }
    });
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!stopping.is_finished(), "it waits for the check-in out");
    assert!(check_ins.try_recv().is_err(), "no check-in meanwhile");
    let _ = out.send(answer);
    let stopped = tokio::time::timeout(Duration::from_secs(10), stopping)
        .await
        .expect("stop_if_idle answers within 10 seconds")
        .unwrap();
    let h = Arc::into_inner(h).expect("the only handle");
    (h, stopped)
}

#[tokio::test(flavor = "multi_thread")]
async fn stop_if_idle_with_nothing_out_ends_the_loop() {
    let dir = tempfile::tempdir().unwrap();
    let (h, mut check_ins) = held_engine(dir.path(), GpuSearch::Found(None));
    let _ = next_check_in(&mut check_ins).await.send(nothing());
    until(&h, Duration::from_secs(10), "online", |s| {
        s.connection == Connection::Online
    })
    .await;
    let stopped = tokio::time::timeout(Duration::from_secs(10), h.stop_if_idle())
        .await
        .expect("stop_if_idle answers");
    assert!(stopped);
    h.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn stop_if_idle_waits_for_a_check_in_that_brings_nothing() {
    let (h, stopped) = stop_with_a_check_in_out(nothing()).await;
    assert!(stopped);
    h.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn stop_if_idle_with_a_job_arriving_leaves_the_job_running() {
    let job = Ok(CheckInAnswer {
        name: NAME.into(),
        cancelled: false,
        job: Some(a_job(1)),
    });
    let (h, stopped) = stop_with_a_check_in_out(job).await;
    assert!(!stopped, "a job came: the loop goes on");
    let s = until(&h, Duration::from_secs(10), "the job in hand", |s| {
        s.job.is_some()
    })
    .await;
    assert_eq!(s.job.unwrap().id, Uuid::from_u128(1));
    // Asked again with the job in hand: no.
    assert!(!h.stop_if_idle().await);
    h.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn stop_if_idle_answers_when_the_check_in_out_is_refused_its_key() {
    let (h, stopped) = stop_with_a_check_in_out(Err(ApiError::Unauthorized)).await;
    assert!(stopped, "no job: the loop has ended");
    assert_eq!(h.status().borrow().connection, Connection::Unauthorized);
    h.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn stop_if_idle_answers_when_the_check_in_out_is_unreachable() {
    let (h, stopped) =
        stop_with_a_check_in_out(Err(ApiError::Unreachable("no answer".into()))).await;
    assert!(stopped);
    h.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn stop_if_idle_during_the_gpu_search_ends_it() {
    let dir = tempfile::tempdir().unwrap();
    let (h, mut check_ins) = held_engine(dir.path(), GpuSearch::Never);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(h.status().borrow().looking_for_gpu);
    let stopped = tokio::time::timeout(Duration::from_secs(10), h.stop_if_idle())
        .await
        .expect("stop_if_idle answers during the search");
    assert!(stopped);
    assert!(check_ins.try_recv().is_err(), "no check-in was sent");
    h.stop().await;
}

/// A job that ends at once, done: an image's variant is `IMAGE_VARIANT`
/// bytes, a video's `VIDEO_VARIANT` (made in software).
struct DoneAtOnce;

const IMAGE_VARIANT: u64 = 300;
const VIDEO_VARIANT: u64 = 7_000;

impl JobCall for DoneAtOnce {
    fn run<'a>(
        &'a self,
        _ctx: &'a JobContext,
        job: &'a Job,
        _progress: &'a Progress,
        _cancel: &'a CancellationToken,
        _waits: &'a Waits,
    ) -> JobFuture<'a> {
        Box::pin(async move {
            let video = job.kind == Kind::Video;
            engine::job::Outcome::Done {
                encoder: video.then_some(Encoder::Software),
                variant_bytes: if video { VIDEO_VARIANT } else { IMAGE_VARIANT },
            }
        })
    }
}

/// `job_json` of a video.
fn video_json(id: u128, size: u64) -> Value {
    let mut job = job_json(id, size, json!({}));
    job["kind"] = json!("VIDEO");
    job["asset"]["name"] = json!("a.mp4");
    job
}

impl World {
    /// The engine of this world with its scratch root at `scratch`, each job run by `job`.
    fn start_running(&self, scratch: &Path, job: Arc<dyn JobCall>) -> Handle {
        Engine::start_with(
            Config {
                scratch_dir: scratch.to_owned(),
                ..self.config()
            },
            self.host.clone(),
            Tuning {
                waits: waits(),
                check_in: None,
                job: Some(job),
                gpu: GpuSearch::Found(None),
            },
        )
        .expect("the engine starts")
    }

    fn kept_stats(&self) -> Option<Value> {
        let bytes = std::fs::read(self.dir.path().join("stats.json")).ok()?;
        Some(serde_json::from_slice(&bytes).unwrap())
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_jobs_done_are_counted_and_kept() {
    let w = world().await;
    // The first check-in brings nothing, so the status before any job is
    // read while no job can have ended.
    w.check_ins(|n, _| match n {
        1 => answer(Some(job_json(1, 1_000, small_webp())), false),
        2 => answer(Some(video_json(2, 50_000)), false),
        _ => answer(None, false),
    })
    .await;
    let h = w.start_running(w.dir.path(), Arc::new(DoneAtOnce));
    assert_eq!(h.status().borrow().stats, Stats::default());
    let s = until(&h, Duration::from_secs(5), "two jobs done", |s| {
        s.recent.len() == 2
    })
    .await;
    h.stop().await;
    let counted = Stats {
        images: Counts {
            count: 1,
            original_bytes: 1_000,
            variant_bytes: IMAGE_VARIANT,
        },
        videos: Counts {
            count: 1,
            original_bytes: 50_000,
            variant_bytes: VIDEO_VARIANT,
        },
    };
    assert_eq!(s.stats, counted);
    let wire = json!({
        "images": { "count": 1, "originalBytes": 1_000, "variantBytes": IMAGE_VARIANT },
        "videos": { "count": 1, "originalBytes": 50_000, "variantBytes": VIDEO_VARIANT },
    });
    assert_eq!(serde_json::to_value(&s).unwrap()["stats"], wire);
    assert_eq!(w.kept_stats(), Some(wire));

    // Started again on the same data folder, the engine goes on from them.
    let again = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path(CHECK_IN))
        .respond_with(CheckIns {
            count: AtomicUsize::new(0),
            // Again nothing at the first check-in.
            script: Box::new(|n, _| {
                answer((n == 1).then(|| job_json(3, 2_000, small_webp())), false)
            }),
        })
        .mount(&again)
        .await;
    let h = Engine::start_with(
        Config {
            check_in_every: Duration::from_millis(50),
            ..config_at(&again.uri(), w.dir.path())
        },
        w.host.clone(),
        Tuning {
            waits: waits(),
            check_in: None,
            job: Some(Arc::new(DoneAtOnce)),
            gpu: GpuSearch::Found(None),
        },
    )
    .expect("the engine starts again");
    assert_eq!(h.status().borrow().stats, counted);
    let s = until(&h, Duration::from_secs(10), "the third job done", |s| {
        !s.recent.is_empty()
    })
    .await;
    h.stop().await;
    let more = Stats {
        images: Counts {
            count: 2,
            original_bytes: 3_000,
            variant_bytes: 2 * IMAGE_VARIANT,
        },
        ..counted
    };
    assert_eq!(s.stats, more);
    assert_eq!(engine::stats::load(w.dir.path()), more);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_or_cancelled_job_counts_nothing() {
    for outcome in [
        engine::job::Outcome::Failed {
            reason: "encoder_error".into(),
            detail: "the encoder stopped".into(),
            reported: true,
        },
        engine::job::Outcome::Cancelled,
    ] {
        let w = world().await;
        w.check_ins(|n, _| match n {
            0 => answer(Some(job_json(1, 1_000, small_webp())), false),
            1 => answer(Some(video_json(2, 50_000)), false),
            _ => answer(None, false),
        })
        .await;
        let h = w.start_running(w.dir.path(), Arc::new(Ends(Some(outcome.clone()))));
        let s = until(&h, Duration::from_secs(5), "two jobs ended", |s| {
            s.recent.len() == 2
        })
        .await;
        h.stop().await;
        assert_eq!(s.stats, Stats::default(), "{outcome:?}");
        assert_eq!(engine::stats::load(w.dir.path()), Stats::default());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_counters_stay_in_the_data_folder() {
    let w = world().await;
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path().join("lightkeeper-transcoder");
    w.check_ins(|n, _| answer((n == 0).then(|| job_json(1, 1_000, small_webp())), false))
        .await;
    let h = w.start_running(&root, Arc::new(DoneAtOnce));
    until(&h, Duration::from_secs(5), "a job done", |s| {
        s.stats.images.count == 1
    })
    .await;
    h.stop().await;
    assert!(w.kept_stats().is_some(), "no stats.json in the data folder");
    assert!(!root.join("stats.json").exists());
    assert!(!scratch.path().join("stats.json").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_save_that_fails_fails_nothing_and_the_next_one_tries_again() {
    let w = world().await;
    // A folder in the file's place: the save cannot write there.
    let file = w.dir.path().join("stats.json");
    std::fs::create_dir(&file).unwrap();
    std::fs::write(file.join("inside"), b"x").unwrap();
    let go_on = Arc::new(AtomicBool::new(false));
    let second = go_on.clone();
    w.check_ins(move |n, _| match n {
        0 => answer(Some(job_json(1, 1_000, small_webp())), false),
        // Offered once only: no third job can be counted before the stop.
        _ if second.swap(false, Ordering::SeqCst) => {
            answer(Some(job_json(2, 2_000, small_webp())), false)
        }
        _ => answer(None, false),
    })
    .await;
    let h = w.start_running(w.dir.path(), Arc::new(DoneAtOnce));
    let s = until(&h, Duration::from_secs(5), "a job done", |s| {
        s.stats.images.count == 1
    })
    .await;
    assert_eq!(last_result(&s), Some("done"));
    std::fs::remove_dir_all(&file).unwrap();
    go_on.store(true, Ordering::SeqCst);
    let s = until(&h, Duration::from_secs(5), "a second job done", |s| {
        s.stats.images.count == 2
    })
    .await;
    h.stop().await;
    assert_eq!(s.stats.images.original_bytes, 3_000);
    assert_eq!(engine::stats::load(w.dir.path()), s.stats);
}

/// The refusal of a check-in from an app below the server's minimum.
fn update_required() -> ApiError {
    ApiError::Refused {
        status: 426,
        code: "update_required".into(),
    }
}

/// A check-in answered as `reply` says for the n-th call (from 0), which
/// tells the time of each call.
struct Answering {
    calls: AtomicUsize,
    seen: tokio::sync::mpsc::UnboundedSender<tokio::time::Instant>,
    reply: Box<dyn Fn(usize) -> Reply + Send + Sync>,
}

impl CheckInCall for Answering {
    fn check_in<'a>(&'a self, _body: &'a CheckIn) -> CheckInFuture<'a> {
        let n = self.calls.fetch_add(1, Ordering::SeqCst);
        let _ = self.seen.send(tokio::time::Instant::now());
        let reply = (self.reply)(n);
        Box::pin(async move { reply })
    }
}

/// An engine on a paused clock whose check-ins `reply` answers, two seconds
/// apart once answered; answers it and the times of its check-ins.
fn scripted_engine(
    dir: &Path,
    reply: impl Fn(usize) -> Reply + Send + Sync + 'static,
) -> (
    Handle,
    tokio::sync::mpsc::UnboundedReceiver<tokio::time::Instant>,
) {
    scripted_engine_with(dir, ToolsPresent::always(), reply)
}

/// `scripted_engine` whose tools are there while `tools_present` says so.
fn scripted_engine_with(
    dir: &Path,
    tools_present: ToolsPresent,
    reply: impl Fn(usize) -> Reply + Send + Sync + 'static,
) -> (
    Handle,
    tokio::sync::mpsc::UnboundedReceiver<tokio::time::Instant>,
) {
    let (seen, calls) = tokio::sync::mpsc::unbounded_channel();
    let mut config = config_at("http://127.0.0.1:9/", dir);
    config.check_in_every = Duration::from_secs(2);
    config.tools_present = tools_present;
    let h = Engine::start_with(
        config,
        Arc::new(FakeHost::default()),
        Tuning {
            waits: Waits::default(),
            check_in: Some(Arc::new(Answering {
                calls: AtomicUsize::new(0),
                seen,
                reply: Box::new(reply),
            })),
            job: None,
            gpu: GpuSearch::Found(None),
        },
    )
    .expect("the engine starts");
    (h, calls)
}

#[tokio::test(start_paused = true)]
async fn update_required_stops_the_work() {
    let dir = tempfile::tempdir().unwrap();
    let (h, mut calls) = scripted_engine(dir.path(), |_| Err(update_required()));
    let first = tokio::time::timeout(Duration::from_secs(600), calls.recv()).await;
    assert!(first.is_ok(), "a first check-in");
    until(&h, Duration::from_secs(10), "update required", |s| {
        s.connection == Connection::UpdateRequired
    })
    .await;
    tokio::time::sleep(Duration::from_secs(600)).await;
    assert!(
        calls.try_recv().is_err(),
        "a check-in after update_required"
    );
    // The screens' commands are still served.
    h.set_paused(true);
    until(&h, Duration::from_secs(10), "paused", |s| s.paused).await;
    assert_eq!(h.clear_cache().await, 0);
    assert_eq!(h.status().borrow().connection, Connection::UpdateRequired);
    let stopped = tokio::time::timeout(Duration::from_secs(1), h.stop_if_idle())
        .await
        .expect("stop_if_idle answers at once");
    assert!(stopped);
    h.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn update_required_ends_the_job_in_hand() {
    let _encodes = support::alone().await;
    let w = world().await;
    let size = w.serve(&w.pics.photo(6000, 4000)).await;
    let refuse = Arc::new(AtomicBool::new(false));
    let said = refuse.clone();
    w.check_ins(move |n, _| {
        if said.load(Ordering::SeqCst) {
            ResponseTemplate::new(426)
                .set_body_json(json!({ "error": "update_required", "minimumVersion": "0.2.0" }))
        } else if n == 0 {
            answer(Some(job_json(1, size, endless_avif())), false)
        } else {
            answer(None, false)
        }
    })
    .await;
    let h = w.start();
    w.until_encoding(&h, Duration::from_secs(20)).await;
    refuse.store(true, Ordering::SeqCst);
    let s = until(&h, Duration::from_secs(5), "update required", |s| {
        s.connection == Connection::UpdateRequired
    })
    .await;
    assert!(s.job.is_none());
    assert_eq!(last_result(&s), Some("cancelled"));
    assert!(w.work_files().is_empty(), "{:?}", w.work_files());
    assert!(!w.encoding(), "the encode still runs");
    assert!(w.reports().await.is_empty(), "{:?}", w.reports().await);
    let sent = w.all_requests().await.len();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        w.all_requests().await.len(),
        sent,
        "a request after update_required"
    );
    assert!(h.stop_if_idle().await);
    h.stop().await;
}

#[tokio::test(start_paused = true)]
async fn another_refusal_is_still_a_server_away() {
    for refusal in [
        ApiError::Refused {
            status: 426,
            code: String::new(),
        },
        ApiError::Refused {
            status: 400,
            code: "update_required".into(),
        },
    ] {
        let dir = tempfile::tempdir().unwrap();
        let first = Mutex::new(Some(refusal));
        let (h, mut calls) = scripted_engine(dir.path(), move |n| match n {
            0 => Err(first.lock().unwrap().take().expect("one refusal")),
            _ => nothing(),
        });
        let bound = Duration::from_secs(600);
        let at0 = tokio::time::timeout(bound, calls.recv())
            .await
            .unwrap()
            .unwrap();
        until(&h, Duration::from_secs(1), "a server away", |s| {
            s.connection == Connection::Unreachable
        })
        .await;
        let at1 = tokio::time::timeout(bound, calls.recv())
            .await
            .unwrap()
            .unwrap();
        // The first wait of a server away.
        assert_eq!((at1 - at0).as_secs(), 5);
        until(&h, Duration::from_secs(10), "online", |s| {
            s.connection == Connection::Online
        })
        .await;
        h.stop().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn stop_if_idle_waiting_on_a_check_in_refused_update_required_answers_true() {
    let (h, stopped) = stop_with_a_check_in_out(Err(update_required())).await;
    assert!(stopped, "no job: the loop has ended");
    assert_eq!(h.status().borrow().connection, Connection::UpdateRequired);
    h.stop().await;
}

#[tokio::test(start_paused = true)]
async fn a_check_in_asked_again_and_taken_goes_back_to_work() {
    let dir = tempfile::tempdir().unwrap();
    let (h, mut calls) = scripted_engine(dir.path(), |n| match n {
        0 => Err(update_required()),
        _ => nothing(),
    });
    let bound = Duration::from_secs(600);
    tokio::time::timeout(bound, calls.recv())
        .await
        .unwrap()
        .unwrap();
    until(&h, Duration::from_secs(10), "update required", |s| {
        s.connection == Connection::UpdateRequired
    })
    .await;
    tokio::time::sleep(bound).await;
    assert!(calls.try_recv().is_err(), "a check-in by itself");
    // The server was put right: one check-in, taken, and the work goes on.
    assert_eq!(h.check_in_again().await, CheckedAgain::Working);
    assert!(calls.try_recv().is_ok(), "the check-in asked");
    assert_eq!(h.status().borrow().connection, Connection::Online);
    let next = tokio::time::timeout(bound, calls.recv())
        .await
        .unwrap()
        .unwrap();
    let after = tokio::time::timeout(bound, calls.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!((after - next).as_secs(), 2, "check-ins as usual again");
    // Asked while at work, it sends nothing more.
    let before = calls.len();
    assert_eq!(h.check_in_again().await, CheckedAgain::Working);
    assert_eq!(calls.len(), before);
    h.stop().await;
}

#[tokio::test(start_paused = true)]
async fn a_check_in_asked_again_and_refused_again_stays() {
    let dir = tempfile::tempdir().unwrap();
    let (h, mut calls) = scripted_engine(dir.path(), |n| match n {
        2 => Err(ApiError::Unreachable("no answer".into())),
        _ => Err(update_required()),
    });
    let bound = Duration::from_secs(600);
    tokio::time::timeout(bound, calls.recv())
        .await
        .unwrap()
        .unwrap();
    until(&h, Duration::from_secs(10), "update required", |s| {
        s.connection == Connection::UpdateRequired
    })
    .await;
    assert_eq!(h.check_in_again().await, CheckedAgain::UpdateRequired);
    assert_eq!(h.check_in_again().await, CheckedAgain::Unreachable);
    assert_eq!(h.status().borrow().connection, Connection::UpdateRequired);
    while calls.try_recv().is_ok() {}
    tokio::time::sleep(bound).await;
    assert!(calls.try_recv().is_err(), "a check-in by itself");
    assert!(h.stop_if_idle().await);
    h.stop().await;
}

#[tokio::test(start_paused = true)]
async fn a_check_in_asked_again_without_the_tools_is_not_sent() {
    let dir = tempfile::tempdir().unwrap();
    let present = Arc::new(AtomicBool::new(true));
    let (h, mut calls) = scripted_engine_with(
        dir.path(),
        ToolsPresent::new({
            let present = present.clone();
            move || present.load(Ordering::SeqCst)
        }),
        |n| match n {
            0 => Err(update_required()),
            _ => nothing(),
        },
    );
    let bound = Duration::from_secs(600);
    tokio::time::timeout(bound, calls.recv())
        .await
        .unwrap()
        .unwrap();
    until(&h, Duration::from_secs(10), "update required", |s| {
        s.connection == Connection::UpdateRequired
    })
    .await;
    // The tools are gone: no check-in, and the status says so, as the work
    // loop does before each check-in.
    present.store(false, Ordering::SeqCst);
    assert_eq!(h.check_in_again().await, CheckedAgain::ToolsMissing);
    assert!(calls.try_recv().is_err(), "a check-in without the tools");
    let s = h.status().borrow().clone();
    assert!(s.tools_missing);
    assert_eq!(s.connection, Connection::UpdateRequired);
    // Back: the check-in is sent and taken.
    present.store(true, Ordering::SeqCst);
    assert_eq!(h.check_in_again().await, CheckedAgain::Working);
    assert!(calls.try_recv().is_ok());
    assert!(!h.status().borrow().tools_missing);
    h.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_check_in_asked_again_without_the_scratch_folder_is_not_sent() {
    let w = world().await;
    let refuse = Arc::new(AtomicBool::new(true));
    let said = refuse.clone();
    w.check_ins(move |_, _| {
        if said.load(Ordering::SeqCst) {
            ResponseTemplate::new(426)
                .set_body_json(json!({ "error": "update_required", "minimumVersion": "0.2.0" }))
        } else {
            answer(None, false)
        }
    })
    .await;
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path().join("lightkeeper-transcoder");
    let h = Engine::start_with(
        scratch_config(&w, &root),
        w.host.clone(),
        Tuning {
            waits: waits(),
            ..no_gpu()
        },
    )
    .expect("the engine starts");
    until(&h, Duration::from_secs(5), "update required", |s| {
        s.connection == Connection::UpdateRequired
    })
    .await;
    // Its `work` gone (as with a drive pulled out): no check-in, and the
    // status says so, as the work loop does before each check-in.
    std::fs::remove_dir_all(root.join("work")).unwrap();
    std::fs::write(root.join("work"), b"in the way").unwrap();
    let asked = w.check_in_bodies().await.len();
    refuse.store(false, Ordering::SeqCst);
    assert_eq!(h.check_in_again().await, CheckedAgain::ScratchMissing);
    assert_eq!(
        w.check_in_bodies().await.len(),
        asked,
        "a check-in was sent"
    );
    let s = h.status().borrow().clone();
    assert!(s.scratch_missing);
    assert_eq!(s.connection, Connection::UpdateRequired);
    // Back: the check-in is sent and taken.
    std::fs::remove_file(root.join("work")).unwrap();
    std::fs::create_dir(root.join("work")).unwrap();
    assert_eq!(h.check_in_again().await, CheckedAgain::Working);
    assert_eq!(w.check_in_bodies().await.len(), asked + 1);
    assert!(!h.status().borrow().scratch_missing);
    h.stop().await;
}
