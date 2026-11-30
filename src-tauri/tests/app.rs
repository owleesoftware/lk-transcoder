//! The app layer as plain Rust: a `Memory` store, a fake `Host` and `wiremock`
//! in place of the server. The real credential store is never touched.

#[path = "../../crates/engine/tests/support/mod.rs"]
mod support;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use engine::api::Credentials;
use engine::engine::{Connection, GpuSearch};
use engine::host::Host;
use engine::settings::Limits;
use engine::toolbox::{self, FetchError, Missing, Own, Pin};
use engine::tools::Tools;
use engine::video::{GpuFound, Skipped};
use lk_transcoder_lib::app::{App, BoxFuture, Downloads, Screen, ToolSource, Toolbox, View};
use lk_transcoder_lib::host::SystemHost;
use lk_transcoder_lib::store::{CredentialStore, Keyring, Memory, StoreError};
use serde_json::{Value, json};
use support::Pictures;
use tokio_util::sync::CancellationToken;
use url::Url;
use uuid::Uuid;
use wiremock::matchers::{method, path, path_regex};
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

const KEY: &str = "lk_secret_key_value";
const TOKEN: &str = "pairing.token.value";
const SIGNATURE: &str = "SECRET_SIG";
const NAME: &str = "Studio PC";
const ACCOUNT: &str = "ana";
const PAIR: &str = "/library/transcoder/pair";
const CHECK_IN: &str = "/library/transcoder/check-in";
const JOB_ROUTE: &str = r"^/library/transcoder/jobs/[0-9a-f-]{36}/";

struct PlentyOfSpace;

impl Host for PlentyOfSpace {
    fn free_space(&self, _dir: &Path) -> std::io::Result<u64> {
        Ok(1 << 40)
    }
    fn keep_awake(&self, _on: bool) {}
}

/// A store that refuses to keep anything.
struct Refusing;

impl CredentialStore for Refusing {
    fn load(&self) -> Result<Option<Credentials>, StoreError> {
        Ok(None)
    }
    fn save(&self, _: &Credentials) -> Result<(), StoreError> {
        Err(StoreError::Unavailable)
    }
    fn clear(&self) -> Result<(), StoreError> {
        Ok(())
    }
}

/// A store whose entry cannot be read until it is cleared.
struct Unreadable {
    broken: AtomicBool,
    cleared: AtomicUsize,
    held: Memory,
}

impl Unreadable {
    fn new() -> Unreadable {
        Unreadable {
            broken: AtomicBool::new(true),
            cleared: AtomicUsize::new(0),
            held: Memory::default(),
        }
    }
}

impl CredentialStore for Unreadable {
    fn load(&self) -> Result<Option<Credentials>, StoreError> {
        if self.broken.load(Ordering::SeqCst) {
            return Err(StoreError::Unreadable);
        }
        self.held.load()
    }
    fn save(&self, credentials: &Credentials) -> Result<(), StoreError> {
        self.held.save(credentials)
    }
    fn clear(&self) -> Result<(), StoreError> {
        self.broken.store(false, Ordering::SeqCst);
        self.cleared.fetch_add(1, Ordering::SeqCst);
        self.held.clear()
    }
}

type Script = dyn Fn(usize) -> ResponseTemplate + Send + Sync;

/// Answers the n-th check-in (from 0) with what the script says.
struct CheckIns(AtomicUsize, Box<Script>);

impl Respond for CheckIns {
    fn respond(&self, _: &Request) -> ResponseTemplate {
        (self.1)(self.0.fetch_add(1, Ordering::SeqCst))
    }
}

fn answer(job: Option<Value>) -> ResponseTemplate {
    ResponseTemplate::new(200)
        .set_body_json(json!({ "name": NAME, "cancelled": false, "job": job }))
}

fn job_json(id: u128, size: u64, settings: Value) -> Value {
    let id = Uuid::from_u128(id);
    json!({
        "id": id, "kind": "IMAGE", "recipeName": "web", "settings": settings,
        "asset": {
            "id": Uuid::from_u128(7), "name": "a.jpg", "size": size,
            "contentType": "image/jpeg", "objectId": id,
        },
    })
}

struct World {
    server: MockServer,
    store: Arc<Memory>,
    dir: tempfile::TempDir,
}

async fn world() -> World {
    World {
        server: MockServer::start().await,
        store: Arc::new(Memory::default()),
        dir: tempfile::tempdir().unwrap(),
    }
}

impl World {
    fn app(&self) -> App {
        self.app_on(self.store.clone())
    }

    fn app_on(&self, store: Arc<dyn CredentialStore>) -> App {
        App::new_with(
            store,
            Arc::new(PlentyOfSpace),
            support::tools(),
            self.dir.path().to_owned(),
            "0.2.0".into(),
            GpuSearch::Found(None),
        )
    }

    fn code(&self) -> String {
        format!("{}#{TOKEN}", self.server.uri())
    }

    async fn pairs(&self) {
        Mock::given(method("POST"))
            .and(path(PAIR))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "key": KEY, "account": ACCOUNT,
                "transcoder": { "id": Uuid::from_u128(9), "name": NAME },
            })))
            .mount(&self.server)
            .await;
    }

    async fn check_ins(&self, script: impl Fn(usize) -> ResponseTemplate + Send + Sync + 'static) {
        Mock::given(method("POST"))
            .and(path(CHECK_IN))
            .respond_with(CheckIns(AtomicUsize::new(0), Box::new(script)))
            .mount(&self.server)
            .await;
    }

    async fn job_route(&self, action: &str, responder: ResponseTemplate) {
        Mock::given(method("POST"))
            .and(path_regex(format!("{JOB_ROUTE}{action}$")))
            .respond_with(responder)
            .mount(&self.server)
            .await;
    }

    /// Serves `file` as the original of job 1 and takes its result.
    async fn serve(&self, file: &Path) -> u64 {
        let bytes = std::fs::read(file).unwrap();
        let size = bytes.len() as u64;
        let uri = self.server.uri();
        self.job_route(
            "source",
            ResponseTemplate::new(200).set_body_json(json!({
                "url": format!("{uri}/bucket/original?sig={SIGNATURE}"),
                "objectId": Uuid::from_u128(1), "size": size,
            })),
        )
        .await;
        Mock::given(method("GET"))
            .and(path("/bucket/original"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(bytes))
            .mount(&self.server)
            .await;
        self.job_route(
            "output",
            ResponseTemplate::new(200).set_body_json(json!({ "upload": {
                "url": format!("{uri}/bucket/result?sig={SIGNATURE}"),
                "headers": {}, "partBytes": 0, "parts": 0,
            }})),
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

    async fn requests_to(&self, route: &str) -> usize {
        self.server
            .received_requests()
            .await
            .unwrap()
            .iter()
            .filter(|r| r.url.path().ends_with(route))
            .count()
    }

    /// Serves a photograph whose AVIF never fits its size, so job 1 encodes
    /// for long; answers its settings and size.
    async fn long_job(&self, pics: &Pictures) -> Value {
        let size = self.serve(&pics.photo(4000, 3000)).await;
        job_json(
            1,
            size,
            json!({ "maxWidth": 4000, "maxHeight": 3000, "maxBytes": 1_000, "format": "AVIF" }),
        )
    }

    fn stored(&self) -> Option<Credentials> {
        self.store.load().unwrap()
    }
}

/// Waits until the app's view passes `test`, and answers it.
async fn until(app: &App, what: &str, test: impl Fn(&View) -> bool) -> View {
    let mut view = app.view();
    let bound = Duration::from_secs(60);
    let reached = tokio::time::timeout(bound, view.wait_for(|v| test(v)))
        .await
        .ok()
        .and_then(|r| r.ok().map(|v| v.clone()));
    match reached {
        Some(v) => v,
        None => panic!("{what} within {bound:?}: {}", json(&view.borrow())),
    }
}

fn json(view: &View) -> String {
    serde_json::to_string(view).unwrap()
}

/// Keeps the JSON of every view the app publishes, from now on.
fn record(app: &App) -> Arc<Mutex<Vec<String>>> {
    let seen = Arc::new(Mutex::new(vec![json(&app.view().borrow())]));
    let mut view = app.view();
    let kept = seen.clone();
    tokio::spawn(async move {
        while view.changed().await.is_ok() {
            let text = json(&view.borrow_and_update());
            kept.lock().unwrap().push(text);
        }
    });
    seen
}

#[tokio::test(flavor = "multi_thread")]
async fn connect_saves_the_key_and_starts() {
    let w = world().await;
    w.pairs().await;
    w.check_ins(|_| answer(None)).await;

    let app = w.app();
    app.start().await;
    assert_eq!(app.view().borrow().screen, Screen::Connect);
    assert_eq!(app.connect(&w.code()).await, Ok(()));
    let held = w.stored().expect("the key is kept");
    assert_eq!(held.server, Url::parse(&w.server.uri()).unwrap());
    assert_eq!(held.key, KEY);
    assert_eq!(held.account, ACCOUNT);
    assert_eq!(app.view().borrow().screen, Screen::Work);
    let view = until(&app, "the name", |v| {
        v.status.as_ref().and_then(|s| s.name.as_deref()) == Some(NAME)
    })
    .await;
    assert_eq!(view.screen, Screen::Work);
    assert_eq!(view.status.as_ref().unwrap().account, ACCOUNT);
    app.quit().await;

    // The next launch starts with the key it kept, and no code.
    let again = w.app();
    again.start().await;
    assert_eq!(again.view().borrow().screen, Screen::Work);
    until(&again, "the name again", |v| {
        v.status.as_ref().and_then(|s| s.name.as_deref()) == Some(NAME)
    })
    .await;
    again.quit().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn connect_answers_why_it_failed() {
    let w = world().await;
    let app = w.app();
    app.start().await;
    for (code, word) in [
        ("   ".to_owned(), "empty"),
        (w.server.uri(), "no_token"),
        (format!("{}/path#{TOKEN}", w.server.uri()), "bad_address"),
        (format!("http://example.com#{TOKEN}"), "not_secure"),
    ] {
        assert_eq!(app.connect(&code).await, Err(word.to_owned()), "{code}");
    }
    assert_eq!(w.requests_to(PAIR).await, 0, "a bad code calls no server");
    assert!(w.stored().is_none());

    Mock::given(method("POST"))
        .and(path(PAIR))
        .respond_with(ResponseTemplate::new(400).set_body_json(json!({ "error": "invalid_code" })))
        .mount(&w.server)
        .await;
    assert_eq!(app.connect(&w.code()).await, Err("invalid_code".to_owned()));
    assert!(w.stored().is_none());

    let closed = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    };
    let code = format!("http://127.0.0.1:{closed}#{TOKEN}");
    assert_eq!(app.connect(&code).await, Err("unreachable".to_owned()));
    assert!(w.stored().is_none());
    assert_eq!(app.view().borrow().screen, Screen::Connect);
}

#[tokio::test(flavor = "multi_thread")]
async fn connect_says_when_the_key_or_the_folder_fails() {
    let w = world().await;
    w.pairs().await;
    w.check_ins(|_| answer(None)).await;

    // A key the store does not take: nothing starts.
    let app = w.app_on(Arc::new(Refusing));
    app.start().await;
    assert_eq!(app.connect(&w.code()).await, Err("store".to_owned()));
    assert_eq!(app.view().borrow().screen, Screen::Connect);
    assert_eq!(w.requests_to(CHECK_IN).await, 0);

    // A data directory that is a file: the key stays kept for the next launch.
    let file = w.dir.path().join("in-the-way");
    std::fs::write(&file, b"").unwrap();
    let app = App::new_with(
        w.store.clone(),
        Arc::new(PlentyOfSpace),
        support::tools(),
        file,
        "0.2.0".into(),
        GpuSearch::Found(None),
    );
    app.start().await;
    assert_eq!(app.connect(&w.code()).await, Err("data_dir".to_owned()));
    assert!(w.stored().is_some(), "the key stays kept");
    assert_eq!(app.view().borrow().screen, Screen::Connect);
    app.start().await;
    let view = app.view().borrow().clone();
    assert_eq!(view.screen, Screen::Connect);
    assert_eq!(view.notice.as_deref(), Some("data_dir"));
}

#[tokio::test(flavor = "multi_thread")]
async fn key_never_leaves_the_store() {
    let w = world().await;
    let pics = Pictures::new();
    let size = w.serve(&pics.photo(400, 300)).await;
    w.pairs().await;
    w.check_ins(move |n| {
        let settings =
            json!({ "maxWidth": 200, "maxHeight": 200, "maxBytes": 100_000, "format": "WEBP" });
        answer((n == 0).then(|| job_json(1, size, settings)))
    })
    .await;

    let app = w.app();
    app.start().await;
    let seen = record(&app);
    app.connect(&w.code()).await.unwrap();
    until(&app, "the job done", |v| {
        v.status
            .as_ref()
            .is_some_and(|s| s.recent.first().is_some_and(|f| f.result == "done"))
    })
    .await;
    assert!(w.requests_to("/done").await > 0);
    app.disconnect().await;
    assert!(w.stored().is_none(), "disconnect forgets the key");
    let view = app.view().borrow().clone();
    assert_eq!(view.screen, Screen::Connect);
    assert!(view.status.is_none());

    tokio::time::sleep(Duration::from_millis(50)).await;
    let seen = seen.lock().unwrap().clone();
    assert!(seen.len() > 3, "views were sent: {seen:?}");
    assert!(
        seen.iter().any(|v| v.contains("\"stage\"")),
        "a view had the job"
    );
    for view in &seen {
        for secret in [KEY, TOKEN, SIGNATURE] {
            assert!(!view.contains(secret), "{secret} in {view}");
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn unauthorized_goes_back_to_connect() {
    let w = world().await;
    w.pairs().await;
    w.check_ins(|_| ResponseTemplate::new(401)).await;

    let app = w.app();
    app.start().await;
    app.connect(&w.code()).await.unwrap();
    let view = until(&app, "the Connect screen", |v| v.screen == Screen::Connect).await;
    assert_eq!(view.notice.as_deref(), Some("unauthorized"));
    assert!(view.status.is_none());
    assert!(w.stored().is_none(), "the key is forgotten");
}

#[tokio::test(flavor = "multi_thread")]
async fn update_required_shows_in_the_view_and_keeps_the_key() {
    let w = world().await;
    w.pairs().await;
    w.check_ins(|_| {
        ResponseTemplate::new(426)
            .set_body_json(json!({ "error": "update_required", "minimumVersion": "0.2.0" }))
    })
    .await;

    let app = w.app();
    app.start().await;
    app.connect(&w.code()).await.unwrap();
    let view = until(&app, "update required", |v| {
        v.status
            .as_ref()
            .is_some_and(|s| s.connection == Connection::UpdateRequired)
    })
    .await;
    assert_eq!(view.screen, Screen::Work);
    assert!(json(&view).contains(r#""connection":"update_required""#));
    tokio::time::sleep(Duration::from_secs(10)).await;
    let view = app.view().borrow().clone();
    assert_eq!(view.screen, Screen::Work);
    assert_eq!(
        view.status.as_ref().map(|s| s.connection),
        Some(Connection::UpdateRequired)
    );
    assert_eq!(w.stored().map(|c| c.key).as_deref(), Some(KEY));
    assert_eq!(w.requests_to(CHECK_IN).await, 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_check_in_asked_again_goes_back_to_work_once_the_server_takes_it() {
    let w = world().await;
    w.pairs().await;
    let refuse = Arc::new(AtomicBool::new(true));
    let said = refuse.clone();
    w.check_ins(move |_| {
        if said.load(Ordering::SeqCst) {
            ResponseTemplate::new(426)
                .set_body_json(json!({ "error": "update_required", "minimumVersion": "0.2.0" }))
        } else {
            answer(None)
        }
    })
    .await;

    let app = w.app();
    app.start().await;
    app.connect(&w.code()).await.unwrap();
    until(&app, "update required", |v| {
        v.status
            .as_ref()
            .is_some_and(|s| s.connection == Connection::UpdateRequired)
    })
    .await;
    // Still refused: the screen stays.
    assert_eq!(app.check_in_again().await, "update_required");
    assert_eq!(
        app.view().borrow().status.as_ref().map(|s| s.connection),
        Some(Connection::UpdateRequired)
    );
    assert_eq!(w.requests_to(CHECK_IN).await, 2);
    // The server put right: taken, and the work goes on.
    refuse.store(false, Ordering::SeqCst);
    assert_eq!(app.check_in_again().await, "working");
    let view = until(&app, "online", |v| {
        v.status
            .as_ref()
            .is_some_and(|s| s.connection == Connection::Online)
    })
    .await;
    assert_eq!(view.screen, Screen::Work);
    assert_eq!(w.stored().map(|c| c.key).as_deref(), Some(KEY));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_disconnect_during_a_check_in_asked_again_leaves_nothing_running() {
    let w = world().await;
    let pics = Pictures::new();
    let job = w.long_job(&pics).await;
    w.pairs().await;
    // The check-in asked again is slow, and hands out a job.
    w.check_ins(move |n| match n {
        0 => ResponseTemplate::new(426)
            .set_body_json(json!({ "error": "update_required", "minimumVersion": "0.2.0" })),
        1 => answer(Some(job.clone())).set_delay(Duration::from_millis(1500)),
        _ => answer(None),
    })
    .await;

    let app = w.app();
    app.start().await;
    app.connect(&w.code()).await.unwrap();
    until(&app, "update required", |v| {
        v.status
            .as_ref()
            .is_some_and(|s| s.connection == Connection::UpdateRequired)
    })
    .await;
    let asking = tokio::spawn({
        let app = app.clone();
        async move { app.check_in_again().await }
    });
    tokio::time::sleep(Duration::from_millis(300)).await;
    app.disconnect().await;
    assert_eq!(app.view().borrow().screen, Screen::Connect);
    assert!(w.stored().is_none());
    assert!(!app.busy());
    let sources = w.requests_to("/source").await;
    // The data folder is free: connecting again at once works.
    assert_eq!(app.connect(&w.code()).await, Ok(()));
    asking.await.unwrap();
    // No job is taken after the disconnect (the new engine's check-ins hand
    // out none).
    tokio::time::sleep(Duration::from_millis(2500)).await;
    assert_eq!(w.requests_to("/source").await, sources);
    until(&app, "online again", |v| {
        v.status
            .as_ref()
            .is_some_and(|s| s.connection == Connection::Online)
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn busy_holds_the_close() {
    let w = world().await;
    let pics = Pictures::new();
    let size = w.serve(&pics.photo(4000, 3000)).await;
    w.pairs().await;
    w.check_ins(move |n| {
        // An AVIF of noise under a size it never fits: it encodes for long.
        let settings =
            json!({ "maxWidth": 4000, "maxHeight": 3000, "maxBytes": 1_000, "format": "AVIF" });
        answer((n == 0).then(|| job_json(1, size, settings)))
    })
    .await;

    let app = w.app();
    app.start().await;
    assert!(!app.busy(), "no job before connecting");
    app.connect(&w.code()).await.unwrap();
    until(&app, "the encode", |v| {
        v.status
            .as_ref()
            .and_then(|s| s.job.as_ref())
            .is_some_and(|j| j.percent >= 10)
    })
    .await;
    assert!(app.busy(), "a job is in hand");
    app.quit().await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(w.requests_to("/fail").await, 0, "quit reports nothing");
    assert_eq!(w.requests_to("/done").await, 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn not_busy_without_a_job() {
    let w = world().await;
    w.pairs().await;
    w.check_ins(|_| answer(None)).await;
    let app = w.app();
    app.start().await;
    app.connect(&w.code()).await.unwrap();
    until(&app, "online", |v| {
        v.status.as_ref().and_then(|s| s.name.as_deref()) == Some(NAME)
    })
    .await;
    assert!(!app.busy());
    app.set_paused(true);
    until(&app, "paused", |v| {
        v.status.as_ref().is_some_and(|s| s.paused)
    })
    .await;
    assert_eq!(app.clear_cache().await, 0);
    app.quit().await;
}

fn encoding(v: &View) -> bool {
    v.status
        .as_ref()
        .and_then(|s| s.job.as_ref())
        .is_some_and(|j| j.percent >= 10)
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unreadable_key_has_its_own_word_and_is_cleared_at_connect() {
    let w = world().await;
    w.pairs().await;
    w.check_ins(|_| answer(None)).await;
    let store = Arc::new(Unreadable::new());
    let app = w.app_on(store.clone());
    app.start().await;
    let view = app.view().borrow().clone();
    assert_eq!(view.screen, Screen::Connect);
    assert_eq!(view.notice.as_deref(), Some("unreadable"));
    assert_eq!(app.connect(&w.code()).await, Ok(()));
    assert!(
        store.cleared.load(Ordering::SeqCst) >= 1,
        "the entry was cleared"
    );
    assert_eq!(store.load().unwrap().unwrap().key, KEY);
    assert_eq!(app.view().borrow().notice, None);
    app.quit().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_connect_is_refused_and_pairs_nothing() {
    let w = world().await;
    w.pairs().await;
    w.check_ins(|_| answer(None)).await;
    let app = w.app();
    app.start().await;
    let code = w.code();
    let (one, two) = tokio::join!(app.connect(&code), app.connect(&code));
    let mut answers = vec![one, two];
    answers.sort();
    assert_eq!(answers, vec![Ok(()), Err("connected".to_owned())]);
    assert_eq!(w.requests_to(PAIR).await, 1, "one pairing");
    // The engine that runs is untouched.
    until(&app, "the name", |v| {
        v.status.as_ref().and_then(|s| s.name.as_deref()) == Some(NAME)
    })
    .await;
    assert_eq!(app.connect(&code).await, Err("connected".to_owned()));
    assert_eq!(app.view().borrow().screen, Screen::Work);
    app.quit().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn disconnect_during_a_job_reports_nothing() {
    let w = world().await;
    let pics = Pictures::new();
    let job = w.long_job(&pics).await;
    w.pairs().await;
    w.check_ins(move |n| answer((n == 0).then(|| job.clone())))
        .await;
    let app = w.app();
    app.start().await;
    app.connect(&w.code()).await.unwrap();
    until(&app, "the encode", encoding).await;
    app.disconnect().await;
    assert!(w.stored().is_none());
    let view = app.view().borrow().clone();
    assert_eq!(view.screen, Screen::Connect);
    assert!(!app.busy());
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(w.requests_to("/fail").await, 0);
    assert_eq!(w.requests_to("/done").await, 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn unauthorized_during_a_job_goes_back_to_connect() {
    let w = world().await;
    let pics = Pictures::new();
    let job = w.long_job(&pics).await;
    w.pairs().await;
    // The job, then a refused key at the next check-in, five seconds on.
    w.check_ins(move |n| {
        if n == 0 {
            answer(Some(job.clone()))
        } else {
            ResponseTemplate::new(401)
        }
    })
    .await;
    let app = w.app();
    app.start().await;
    app.connect(&w.code()).await.unwrap();
    until(&app, "the encode", encoding).await;
    let view = until(&app, "the Connect screen", |v| v.screen == Screen::Connect).await;
    assert_eq!(view.notice.as_deref(), Some("unauthorized"));
    assert!(w.stored().is_none());
    assert!(!app.busy());
    assert_eq!(w.requests_to("/fail").await, 0);
}

/// Removes the test's entry from the real store however the test ends.
struct Removes(&'static str);

impl Drop for Removes {
    fn drop(&mut self) {
        let _ = Keyring::with_service(self.0).clear();
    }
}

/// The product's path on the real credential store, under a service of the
/// test's own: run it by hand with
/// `cargo test -p lk-transcoder --test app keyring_through_the_app -- --ignored`.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "uses the system's credential store"]
async fn keyring_through_the_app() {
    const SERVICE: &str = "Lightkeeper Transcoder app test";
    let _removes = Removes(SERVICE);
    let entry = || Keyring::with_service(SERVICE);
    entry().clear().unwrap();

    let w = world().await;
    w.pairs().await;
    w.check_ins(|_| answer(None)).await;

    let app = w.app_on(Arc::new(entry()));
    app.start().await;
    assert_eq!(app.view().borrow().screen, Screen::Connect);
    assert_eq!(app.connect(&w.code()).await, Ok(()));
    let held = entry().load().unwrap().expect("the entry exists");
    assert_eq!(held.key, KEY);
    assert_eq!(held.account, ACCOUNT);
    app.quit().await;

    let again = w.app_on(Arc::new(entry()));
    again.start().await;
    assert_eq!(again.view().borrow().screen, Screen::Work, "no code needed");
    until(&again, "the name", |v| {
        v.status.as_ref().and_then(|s| s.name.as_deref()) == Some(NAME)
    })
    .await;
    again.disconnect().await;
    assert!(entry().load().unwrap().is_none(), "the entry is gone");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_software_switch_is_kept() {
    let w = world().await;
    w.pairs().await;
    w.check_ins(|_| answer(None)).await;
    let app = w.app();
    app.start().await;
    assert_eq!(app.connect(&w.code()).await, Ok(()));
    let forced = |v: &View| v.status.as_ref().map(|s| s.force_software);
    let view = until(&app, "the name", |v| {
        v.status.as_ref().and_then(|s| s.name.as_deref()) == Some(NAME)
    })
    .await;
    assert_eq!(forced(&view), Some(false));
    let shown: Value = serde_json::from_str(&json(&view)).unwrap();
    assert_eq!(shown["status"]["forceSoftware"], false);
    assert_eq!(shown["status"]["gpu"], Value::Null);

    assert_eq!(app.set_force_software(true), Ok(()));
    until(&app, "the switch on", |v| forced(v) == Some(true)).await;
    let file = w.dir.path().join("settings.json");
    let kept: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    assert_eq!(kept, json!({ "forceSoftware": true }));
    app.quit().await;

    // The next start reads it.
    let again = w.app();
    again.start().await;
    assert_eq!(forced(&again.view().borrow()), Some(true));

    // A save that fails says so and changes nothing: the switch goes back.
    std::fs::remove_file(&file).unwrap();
    std::fs::create_dir(&file).unwrap();
    assert_eq!(again.set_force_software(false), Err("settings".to_owned()));
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(forced(&again.view().borrow()), Some(true));
    again.quit().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_view_says_why_a_gpu_is_not_used() {
    let w = world().await;
    w.pairs().await;
    w.check_ins(|_| answer(None)).await;
    let app = App::new_with(
        w.store.clone(),
        Arc::new(PlentyOfSpace),
        support::tools(),
        w.dir.path().to_owned(),
        "0.2.0".into(),
        GpuSearch::Answered(GpuFound {
            encoder: None,
            skipped: vec![Skipped {
                name: "NVENC".to_owned(),
                reason: "The minimum required Nvidia driver for nvenc is 610.00 or newer"
                    .to_owned(),
            }],
        }),
    );
    app.start().await;
    assert_eq!(app.connect(&w.code()).await, Ok(()));
    let view = until(&app, "the name", |v| {
        v.status.as_ref().and_then(|s| s.name.as_deref()) == Some(NAME)
    })
    .await;
    app.quit().await;
    let shown: Value = serde_json::from_str(&json(&view)).unwrap();
    assert_eq!(shown["status"]["gpu"], Value::Null);
    assert_eq!(
        shown["status"]["gpuSkipped"],
        json!([{ "name": "NVENC", "reason": "The minimum required Nvidia driver for nvenc is 610.00 or newer" }])
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_limits_are_kept_and_apply_from_the_next_job() {
    let w = world().await;
    let pics = Pictures::new();
    // Two megapixels, taken slowly, so that job 1 is still downloading when
    // the limit is set.
    let bytes = std::fs::read(pics.photo(2000, 1000)).unwrap();
    let size = bytes.len() as u64;
    let uri = w.server.uri();
    w.job_route(
        "source",
        ResponseTemplate::new(200).set_body_json(json!({
            "url": format!("{uri}/bucket/original?sig={SIGNATURE}"),
            "objectId": Uuid::from_u128(1), "size": size,
        })),
    )
    .await;
    Mock::given(method("GET"))
        .and(path("/bucket/original"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_bytes(bytes)
                .set_delay(Duration::from_secs(2)),
        )
        .mount(&w.server)
        .await;
    w.job_route(
        "output",
        ResponseTemplate::new(200).set_body_json(json!({ "upload": {
            "url": format!("{uri}/bucket/result?sig={SIGNATURE}"),
            "headers": {}, "partBytes": 0, "parts": 0,
        }})),
    )
    .await;
    Mock::given(method("PUT"))
        .and(path("/bucket/result"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&w.server)
        .await;
    w.job_route(
        "done",
        ResponseTemplate::new(200).set_body_json(json!({ "variant": {} })),
    )
    .await;
    w.job_route("fail", ResponseTemplate::new(204)).await;
    w.pairs().await;
    let recipe =
        json!({ "maxWidth": 800, "maxHeight": 800, "maxBytes": 1_000_000, "format": "WEBP" });
    // Job 2 is of the same original as job 1.
    let mut second = job_json(2, size, recipe.clone());
    second["asset"]["objectId"] = json!(Uuid::from_u128(1));
    w.check_ins(move |n| match n {
        0 => answer(Some(job_json(1, size, recipe.clone()))),
        _ => answer(Some(second.clone())),
    })
    .await;

    let app = w.app();
    app.start().await;
    app.connect(&w.code()).await.unwrap();
    let limits_of = |v: &View| v.status.as_ref().map(|s| s.limits);
    let view = until(&app, "job 1", |v| {
        v.status.as_ref().is_some_and(|s| s.job.is_some())
    })
    .await;
    // Empty at first.
    assert_eq!(limits_of(&view), Some(Limits::default()));
    let shown: Value = serde_json::from_str(&json(&view)).unwrap();
    assert_eq!(shown["status"]["limits"], json!({}));

    // Set while job 1 is downloading: job 1 keeps what it started with.
    let one = Limits {
        max_megapixels: Some(1),
        ..Limits::default()
    };
    assert_eq!(app.set_limits(one), Ok(()));
    let view = until(&app, "the limit shown", |v| limits_of(v) == Some(one)).await;
    let shown: Value = serde_json::from_str(&json(&view)).unwrap();
    assert_eq!(shown["status"]["limits"], json!({ "maxMegapixels": 1 }));
    let file = w.dir.path().join("settings.json");
    let kept: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    assert_eq!(kept, json!({ "forceSoftware": false, "maxMegapixels": 1 }));

    // Job 1 is done; job 2, started after the change, is refused.
    let view = until(&app, "job 2 ended", |v| {
        v.status.as_ref().is_some_and(|s| s.recent.len() >= 2)
    })
    .await;
    let recent = &view.status.as_ref().unwrap().recent;
    let first = recent.last().unwrap();
    assert_eq!(first.result, "done", "{recent:?}");
    let second = &recent[recent.len() - 2];
    assert_eq!(second.result, "failed");
    assert_eq!(second.reason.as_deref(), Some("unsupported_input"));
    assert_eq!(
        second.detail.as_deref(),
        Some("the picture is too large (2000 by 1000)")
    );

    // The switch keeps the limits beside it.
    assert_eq!(app.set_force_software(true), Ok(()));
    let kept: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    assert_eq!(kept, json!({ "forceSoftware": true, "maxMegapixels": 1 }));

    // Only whole numbers from 1 to 1,000,000: anything else changes nothing.
    for wrong in [Some(0), Some(1_000_001)] {
        let bad = Limits {
            gpu_failures: wrong,
            ..one
        };
        assert_eq!(app.set_limits(bad), Err("limits".to_owned()));
    }
    let kept: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    assert_eq!(kept, json!({ "forceSoftware": true, "maxMegapixels": 1 }));
    app.quit().await;

    // The next start reads them.
    let again = w.app();
    again.start().await;
    assert_eq!(limits_of(&again.view().borrow()), Some(one));

    // A save that fails says so and changes nothing.
    std::fs::remove_file(&file).unwrap();
    std::fs::create_dir(&file).unwrap();
    assert_eq!(
        again.set_limits(Limits::default()),
        Err("settings".to_owned())
    );
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(limits_of(&again.view().borrow()), Some(one));
    again.quit().await;
}

// The tools gate, with a fake toolbox: its pins are two small archives, its
// download writes empty files where the tools go (or fails as a test says),
// and its probe answers what a test says for each folder. Finding the files
// is the engine's own `toolbox::present`.

const FFMPEG_BYTES: u64 = 119_467_219;
const VIPS_BYTES: u64 = 11_472_086;

fn fake_pins() -> Vec<Pin> {
    let pin = |name: &'static str, size: u64| Pin {
        name,
        version: "1.0".into(),
        url: format!("https://example.org/{name}/{name}-1.0.zip"),
        sha256: "0".repeat(64),
        size,
        unpacked: size * 2,
        licence: "GNU GPL, version 3 or later".into(),
        files: Vec::new(),
    };
    vec![pin("ffmpeg", FFMPEG_BYTES), pin("libvips", VIPS_BYTES)]
}

/// How the fake download ends.
#[derive(Clone)]
enum Ends {
    /// The files are written.
    Fetched,
    /// Waits for a cancel.
    Held,
    Fails(FetchError),
    /// The files are written, then ffprobe is removed (an antivirus program
    /// takes it), and the fetch answers that it went well.
    Removed,
}

struct FakeToolbox {
    ends: Mutex<Ends>,
    /// What the probe answers for a folder (by FFmpeg's or libvips's
    /// folder); anything else passes.
    probes: Mutex<Vec<(PathBuf, Result<(), Missing>)>>,
    probed: AtomicUsize,
    /// The next probes that wait for their cancel.
    hangs: AtomicUsize,
    /// Every probe from now on waits for ever, its cancel unheard: a holder
    /// of `lifecycle` that never lets go.
    stuck: AtomicBool,
    /// Whether the data folder's lock was held, as each fetch found it.
    locked: Mutex<Vec<bool>>,
    /// Each fetch's `fresh`.
    fresh: Mutex<Vec<bool>>,
    /// The tools of the tests' environment, which run, in place of the
    /// located files.
    real: bool,
}

impl FakeToolbox {
    fn new(ends: Ends) -> Arc<FakeToolbox> {
        Arc::new(FakeToolbox::with(ends, false))
    }

    fn with(ends: Ends, real: bool) -> FakeToolbox {
        FakeToolbox {
            ends: Mutex::new(ends),
            probes: Mutex::new(Vec::new()),
            probed: AtomicUsize::new(0),
            hangs: AtomicUsize::new(0),
            stuck: AtomicBool::new(false),
            locked: Mutex::new(Vec::new()),
            fresh: Mutex::new(Vec::new()),
            real,
        }
    }

    fn answer(&self, dir: &Path, answer: Result<(), Missing>) {
        let mut probes = self.probes.lock().unwrap();
        probes.retain(|(d, _)| d != dir);
        probes.push((dir.to_owned(), answer));
    }

    fn ends(&self, ends: Ends) {
        *self.ends.lock().unwrap() = ends;
    }

    fn fetches(&self) -> usize {
        self.fresh.lock().unwrap().len()
    }
}

/// Empty files where each tool goes.
fn write_tools(tools: &Tools) {
    for file in [
        &tools.ffmpeg,
        &tools.ffprobe,
        &tools.vips,
        &tools.vipsheader,
    ] {
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, b"").unwrap();
    }
}

impl Toolbox for FakeToolbox {
    fn pins(&self) -> Vec<Pin> {
        fake_pins()
    }

    fn locate(&self, data_dir: &Path, own: &Own) -> Tools {
        if self.real {
            support::tools()
        } else {
            toolbox::locate(data_dir, own)
        }
    }

    fn probe<'a>(
        &'a self,
        tools: &'a Tools,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<(), Missing>> {
        self.probed.fetch_add(1, Ordering::SeqCst);
        let hangs = self
            .hangs
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
            .is_ok();
        let probes = self.probes.lock().unwrap().clone();
        let answer = probes
            .into_iter()
            .find(|(dir, _)| tools.ffmpeg.starts_with(dir) || tools.vips.starts_with(dir))
            .map_or(Ok(()), |(_, answer)| answer);
        let stuck = self.stuck.load(Ordering::SeqCst);
        Box::pin(async move {
            if stuck {
                std::future::pending::<()>().await;
            }
            if hangs {
                cancel.cancelled().await;
                return Err(Missing::DoesNotRun {
                    tool: "ffmpeg".into(),
                    detail: "the check was stopped".into(),
                });
            }
            answer
        })
    }

    fn fetch<'a>(
        &'a self,
        data_dir: &'a Path,
        own: &'a Own,
        fresh: bool,
        _host: &'a dyn Host,
        _version: &'a str,
        progress: &'a (dyn Fn(u64, u64) + Sync),
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<(), FetchError>> {
        Box::pin(async move {
            self.fresh.lock().unwrap().push(fresh);
            // Another lock of the data folder is refused while the gate holds it.
            let held = matches!(
                engine::engine::lock_data_dir(data_dir),
                Err(engine::engine::StartError::InUse)
            );
            self.locked.lock().unwrap().push(held);
            // As the toolbox counts: the pins wanted.
            let pins = self.pins();
            let all: u64 = toolbox::wanted(&pins, own).iter().map(|pin| pin.size).sum();
            for step in 0..=10 {
                progress(all / 10 * step, all);
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            let ends = self.ends.lock().unwrap().clone();
            match ends {
                Ends::Fetched => {
                    write_tools(&toolbox::locate(data_dir, own));
                    Ok(())
                }
                Ends::Held => {
                    cancel.cancelled().await;
                    Err(FetchError::Cancelled)
                }
                Ends::Fails(error) => Err(error),
                Ends::Removed => {
                    let tools = toolbox::locate(data_dir, own);
                    write_tools(&tools);
                    std::fs::remove_file(&tools.ffprobe).unwrap();
                    Ok(())
                }
            }
        })
    }

    fn look_every(&self) -> Duration {
        Duration::from_millis(100)
    }
}

impl World {
    fn gated(&self, toolbox: Arc<FakeToolbox>) -> App {
        App::new_with(
            self.store.clone(),
            Arc::new(PlentyOfSpace),
            ToolSource::Toolbox(toolbox),
            self.dir.path().to_owned(),
            "0.2.0".into(),
            GpuSearch::Found(None),
        )
    }

    /// A key kept, of this world's server, which answers each check-in with no job.
    async fn paired(&self) {
        self.store
            .save(&Credentials {
                server: Url::parse(&self.server.uri()).unwrap(),
                key: KEY.into(),
                account: ACCOUNT.into(),
            })
            .unwrap();
        self.check_ins(|_| answer(None)).await;
    }
}

fn tools_of(view: &View) -> Value {
    serde_json::to_value(view).unwrap()["tools"].clone()
}

fn state_of(view: &View) -> String {
    tools_of(view)["state"].as_str().unwrap().to_owned()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_start_without_the_tools_asks_for_them_and_starts_no_engine() {
    let w = world().await;
    w.paired().await;
    let toolbox = FakeToolbox::new(Ends::Fetched);
    let app = w.gated(toolbox.clone());
    assert_eq!(state_of(&app.view().borrow()), "checking");
    app.start().await;
    let view = app.view().borrow().clone();
    let tools = tools_of(&view);
    assert_eq!(
        tools,
        json!({
            "state": "missing", "reason": null, "name": null,
            "bytes": FFMPEG_BYTES + VIPS_BYTES, "downloadFailed": false,
            "pins": [
                { "name": "ffmpeg", "version": "1.0", "licence": "GNU GPL, version 3 or later",
                  "from": "example.org/ffmpeg/ffmpeg-1.0.zip" },
                { "name": "libvips", "version": "1.0", "licence": "GNU GPL, version 3 or later",
                  "from": "example.org/libvips/libvips-1.0.zip" },
            ],
            "ffmpegDir": null, "vipsDir": null,
        })
    );
    assert_ne!(view.screen, Screen::Work);
    assert!(view.status.is_none());
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(w.requests_to(CHECK_IN).await, 0, "no engine, no check-in");

    // Download: its progress, then the tools ready and the engine started.
    let seen = record(&app);
    app.fetch_tools().await.unwrap();
    let view = until(&app, "the engine", |v| v.screen == Screen::Work).await;
    assert_eq!(state_of(&view), "ready");
    until(&app, "the name", |v| {
        v.status.as_ref().and_then(|s| s.name.as_deref()) == Some(NAME)
    })
    .await;
    assert_eq!(
        *toolbox.locked.lock().unwrap(),
        [true],
        "the gate holds the lock"
    );
    let seen = seen.lock().unwrap().clone();
    let downloading: Vec<Value> = seen
        .iter()
        .map(|v| serde_json::from_str::<Value>(v).unwrap()["tools"].clone())
        .filter(|t| t["state"] == "downloading")
        .collect();
    assert!(downloading.len() >= 2, "{seen:?}");
    let all = FFMPEG_BYTES + VIPS_BYTES;
    assert!(downloading.iter().all(|t| t["total"] == all));
    let done: Vec<u64> = downloading
        .iter()
        .map(|t| t["done"].as_u64().unwrap())
        .collect();
    assert!(done.windows(2).all(|p| p[0] <= p[1]), "{done:?}");
    app.quit().await;

    // The next start finds them, and goes straight on.
    let again = w.gated(toolbox.clone());
    again.start().await;
    let view = again.view().borrow().clone();
    assert_eq!(state_of(&view), "ready");
    assert_eq!(view.screen, Screen::Work);
    again.quit().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn each_failure_of_the_download_has_its_word() {
    for (error, word, needs) in [
        (FetchError::Unreachable("no".into()), "unreachable", None),
        (
            FetchError::Refused {
                name: "libvips".into(),
                status: 404,
            },
            "refused",
            None,
        ),
        (FetchError::NotTheFile, "notTheFile", None),
        (
            FetchError::NoSpace {
                needs: 400_000_000,
                has: 3,
            },
            "noSpace",
            Some(400_000_000u64),
        ),
        (FetchError::Unpack("no".into()), "unpack", None),
    ] {
        let w = world().await;
        w.paired().await;
        let app = w.gated(FakeToolbox::new(Ends::Fails(error)));
        app.start().await;
        app.fetch_tools().await.unwrap();
        let tools = tools_of(&app.view().borrow());
        assert_eq!(tools["state"], "failed", "{word}");
        assert_eq!(tools["reason"], word);
        match needs {
            Some(n) => assert_eq!(tools["needs"], n),
            None => assert!(tools.get("needs").is_none(), "{tools}"),
        }
        // A refusal names the pin whose address refused.
        match word {
            "refused" => assert_eq!(tools["name"], "libvips"),
            _ => assert!(tools.get("name").is_none(), "{tools}"),
        }
        assert_ne!(app.view().borrow().screen, Screen::Work);
        assert_eq!(w.requests_to(CHECK_IN).await, 0);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cancelled_download_asks_again() {
    let w = world().await;
    w.paired().await;
    let app = w.gated(FakeToolbox::new(Ends::Held));
    app.start().await;
    let fetching = tokio::spawn({
        let app = app.clone();
        async move { app.fetch_tools().await }
    });
    until(&app, "the download", |v| state_of(v) == "downloading").await;
    app.cancel_fetch_tools();
    assert_eq!(fetching.await.unwrap(), Ok(()));
    let tools = tools_of(&app.view().borrow());
    assert_eq!(tools["state"], "missing");
    assert_eq!(tools["bytes"], FFMPEG_BYTES + VIPS_BYTES);
    assert_eq!(w.requests_to(CHECK_IN).await, 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn quitting_during_the_download_cancels_it() {
    let w = world().await;
    w.paired().await;
    let app = w.gated(FakeToolbox::new(Ends::Held));
    app.start().await;
    let fetching = tokio::spawn({
        let app = app.clone();
        async move { app.fetch_tools().await }
    });
    until(&app, "the download", |v| state_of(v) == "downloading").await;
    assert!(!app.busy(), "no job in hand: the close asks nothing");
    tokio::time::timeout(Duration::from_secs(5), app.quit())
        .await
        .expect("quit ends the download");
    assert_eq!(fetching.await.unwrap(), Ok(()));
    assert_eq!(w.requests_to(CHECK_IN).await, 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn folders_of_ones_own_are_kept_and_probed() {
    let w = world().await;
    w.paired().await;
    // Settings kept before, which the folders keep beside them.
    std::fs::write(
        w.dir.path().join("settings.json"),
        br#"{"forceSoftware":true,"maxMegapixels":7}"#,
    )
    .unwrap();
    let toolbox = FakeToolbox::new(Ends::Fetched);
    let app = w.gated(toolbox.clone());
    app.start().await;
    assert_eq!(state_of(&app.view().borrow()), "missing");

    let mine = tempfile::tempdir().unwrap();
    let ffmpeg_dir = mine.path().join("ffmpeg");
    let vips_dir = mine.path().join("vips");
    let own = Own {
        ffmpeg_dir: Some(ffmpeg_dir.clone()),
        vips_dir: Some(vips_dir.clone()),
    };
    let tools = toolbox::locate(w.dir.path(), &own);
    write_tools(&tools);
    std::fs::remove_file(&tools.ffprobe).unwrap();
    let text = |p: &Path| Some(p.to_string_lossy().into_owned());

    // A file that is not there.
    assert_eq!(
        app.set_tools_dirs(text(&ffmpeg_dir), text(&vips_dir)).await,
        Ok(())
    );
    let kept: Value =
        serde_json::from_slice(&std::fs::read(w.dir.path().join("settings.json")).unwrap())
            .unwrap();
    assert_eq!(
        kept,
        json!({
            "forceSoftware": true, "maxMegapixels": 7,
            "ffmpegDir": ffmpeg_dir, "vipsDir": vips_dir,
        })
    );
    let view = app.view().borrow().clone();
    let shown = tools_of(&view);
    assert_eq!(shown["state"], "missing");
    assert_eq!(shown["reason"], "file");
    assert_eq!(
        shown["name"],
        tools.ffprobe.file_name().unwrap().to_str().unwrap()
    );
    assert_eq!(shown["ffmpegDir"], json!(ffmpeg_dir));
    assert_eq!(shown["vipsDir"], json!(vips_dir));
    assert_eq!(shown["bytes"], 0, "nothing to download");
    assert_eq!(w.requests_to(CHECK_IN).await, 0);

    // There, but the probe finds no encoder: it is looked at again.
    toolbox.answer(&ffmpeg_dir, Err(Missing::Encoder("libx265".into())));
    std::fs::write(&tools.ffprobe, b"").unwrap();
    let view = until(&app, "the encoder missing", |v| {
        tools_of(v)["reason"] == "encoder"
    })
    .await;
    assert_eq!(tools_of(&view)["name"], "libx265");
    let probed = toolbox.probed.load(Ordering::SeqCst);
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(
        toolbox.probed.load(Ordering::SeqCst) > probed,
        "probed again"
    );

    // A tool that does not start.
    toolbox.answer(
        &ffmpeg_dir,
        Err(Missing::DoesNotRun {
            tool: "ffprobe".into(),
            detail: "it ended with an error".into(),
        }),
    );
    let view = until(&app, "a tool that does not start", |v| {
        tools_of(v)["reason"] == "tool"
    })
    .await;
    assert_eq!(tools_of(&view)["name"], "ffprobe");

    // One that passes: ready, and the engine starts with it.
    toolbox.answer(&ffmpeg_dir, Ok(()));
    let view = until(&app, "the engine", |v| v.screen == Screen::Work).await;
    assert_eq!(state_of(&view), "ready");
    until(&app, "the name", |v| {
        v.status.as_ref().and_then(|s| s.name.as_deref()) == Some(NAME)
    })
    .await;
    assert_eq!(
        view.status
            .as_ref()
            .map(|s| (s.force_software, s.limits.max_megapixels)),
        Some((true, Some(7)))
    );

    // Back to the downloaded copy, which is not there: the engine stops.
    assert_eq!(app.set_tools_dirs(None, Some(String::new())).await, Ok(()));
    let view = app.view().borrow().clone();
    let shown = tools_of(&view);
    assert_eq!(shown["state"], "missing");
    assert_eq!(shown["reason"], Value::Null);
    assert_eq!(shown["bytes"], FFMPEG_BYTES + VIPS_BYTES);
    assert_eq!(shown["ffmpegDir"], Value::Null);
    assert!(view.status.is_none());
    let kept: Value =
        serde_json::from_slice(&std::fs::read(w.dir.path().join("settings.json")).unwrap())
            .unwrap();
    assert_eq!(kept, json!({ "forceSoftware": true, "maxMegapixels": 7 }));

    // A folder that is not a whole path is refused, and nothing changes.
    assert_eq!(
        app.set_tools_dirs(Some("tools".into()), None).await,
        Err("folder".to_owned())
    );
    let kept: Value =
        serde_json::from_slice(&std::fs::read(w.dir.path().join("settings.json")).unwrap())
            .unwrap();
    assert_eq!(kept, json!({ "forceSoftware": true, "maxMegapixels": 7 }));
    app.quit().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn tools_that_vanish_bring_the_tools_screen_back() {
    let w = world().await;
    w.paired().await;
    let toolbox = FakeToolbox::new(Ends::Fetched);
    let app = w.gated(toolbox.clone());
    app.start().await;
    app.fetch_tools().await.unwrap();
    until(&app, "the name", |v| {
        v.status.as_ref().and_then(|s| s.name.as_deref()) == Some(NAME)
    })
    .await;
    let tools = toolbox::locate(w.dir.path(), &Own::default());
    std::fs::remove_file(&tools.vips).unwrap();
    let view = until(&app, "the tools screen", |v| state_of(v) == "missing").await;
    assert_eq!(tools_of(&view)["bytes"], FFMPEG_BYTES + VIPS_BYTES);
    // The engine is stopped: no more check-ins.
    until(&app, "the engine stopped", |v| v.status.is_none()).await;
    let asked = w.requests_to(CHECK_IN).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(w.requests_to(CHECK_IN).await, asked);
    app.quit().await;
}

/// Each `downloading` view the app published.
fn downloads(seen: &Mutex<Vec<String>>) -> Vec<Value> {
    seen.lock()
        .unwrap()
        .iter()
        .map(|v| serde_json::from_str::<Value>(v).unwrap()["tools"].clone())
        .filter(|t| t["state"] == "downloading")
        .collect()
}

/// How many times the view went to Work from another screen.
fn starts(seen: &Mutex<Vec<String>>) -> usize {
    let screens: Vec<String> = seen
        .lock()
        .unwrap()
        .iter()
        .map(|v| serde_json::from_str::<Value>(v).unwrap()["screen"].to_string())
        .collect();
    screens
        .windows(2)
        .filter(|p| p[0] != "\"work\"" && p[1] == "\"work\"")
        .count()
}

#[tokio::test(flavor = "multi_thread")]
async fn one_download_at_a_time_and_cancel_reaches_it() {
    let w = world().await;
    w.paired().await;
    let toolbox = FakeToolbox::new(Ends::Held);
    let app = w.gated(toolbox.clone());
    app.start().await;

    // A cancel with nothing under way changes nothing.
    let before = app.view().borrow().clone();
    app.cancel_fetch_tools();
    assert_eq!(*app.view().borrow(), before);

    let spawn = |app: &App| {
        let app = app.clone();
        tokio::spawn(async move { app.fetch_tools().await })
    };
    let (one, two) = (spawn(&app), spawn(&app));
    until(&app, "the download", |v| state_of(v) == "downloading").await;
    app.cancel_fetch_tools();
    let ended = tokio::time::timeout(Duration::from_secs(5), async {
        (one.await.unwrap(), two.await.unwrap())
    })
    .await
    .expect("the cancel ends the download, and the second call with it");
    assert_eq!(ended, (Ok(()), Ok(())));
    assert_eq!(toolbox.fetches(), 1, "one download");
    assert_eq!(state_of(&app.view().borrow()), "missing");
    assert_eq!(w.requests_to(CHECK_IN).await, 0);

    // Two that end: one download, one engine started.
    toolbox.ends(Ends::Fetched);
    let seen = record(&app);
    let (one, two) = (spawn(&app), spawn(&app));
    assert_eq!((one.await.unwrap(), two.await.unwrap()), (Ok(()), Ok(())));
    until(&app, "the name", |v| {
        v.status.as_ref().and_then(|s| s.name.as_deref()) == Some(NAME)
    })
    .await;
    assert_eq!(toolbox.fetches(), 2);
    assert_eq!(starts(&seen), 1, "one engine start");
    app.quit().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_change_of_folders_cancels_the_download_and_looks_again() {
    let w = world().await;
    w.paired().await;
    let toolbox = FakeToolbox::new(Ends::Held);
    let app = w.gated(toolbox.clone());
    app.start().await;
    let fetching = tokio::spawn({
        let app = app.clone();
        async move { app.fetch_tools().await }
    });
    until(&app, "the download", |v| state_of(v) == "downloading").await;
    let mine = tempfile::tempdir().unwrap();
    let own = Own {
        ffmpeg_dir: Some(mine.path().join("ffmpeg")),
        vips_dir: Some(mine.path().join("vips")),
    };
    write_tools(&toolbox::locate(w.dir.path(), &own));
    let text = |p: &Option<PathBuf>| p.as_ref().map(|p| p.to_string_lossy().into_owned());
    let changed = tokio::time::timeout(
        Duration::from_secs(5),
        app.set_tools_dirs(text(&own.ffmpeg_dir), text(&own.vips_dir)),
    )
    .await
    .expect("the download is cancelled");
    assert_eq!(changed, Ok(()));
    assert_eq!(fetching.await.unwrap(), Ok(()));
    let view = until(&app, "the engine", |v| v.screen == Screen::Work).await;
    assert_eq!(state_of(&view), "ready");
    assert_eq!(toolbox.fetches(), 1);
    app.quit().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_save_that_fails_after_a_look_was_cancelled_looks_again() {
    let w = world().await;
    w.paired().await;
    let mine = tempfile::tempdir().unwrap();
    let own = Own {
        ffmpeg_dir: Some(mine.path().join("ffmpeg")),
        vips_dir: None,
    };
    let toolbox = FakeToolbox::new(Ends::Fetched);
    write_tools(&toolbox::locate(w.dir.path(), &own));
    std::fs::write(
        w.dir.path().join("settings.json"),
        serde_json::to_vec(&json!({ "ffmpegDir": own.ffmpeg_dir })).unwrap(),
    )
    .unwrap();
    // The first look's probe hangs until it is cancelled.
    toolbox.hangs.store(1, Ordering::SeqCst);
    let app = w.gated(toolbox.clone());
    let starting = tokio::spawn({
        let app = app.clone();
        async move { app.start().await }
    });
    while toolbox.probed.load(Ordering::SeqCst) == 0 {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(state_of(&app.view().borrow()), "checking");
    // A save that fails: settings.json is a folder now.
    let file = w.dir.path().join("settings.json");
    std::fs::remove_file(&file).unwrap();
    std::fs::create_dir(&file).unwrap();
    assert_eq!(
        app.set_tools_dirs(None, None).await,
        Err("settings".to_owned())
    );
    starting.await.unwrap();
    // Not left on "checking": the gate looked again.
    let view = app.view().borrow().clone();
    assert_eq!(state_of(&view), "missing", "{}", json(&view));
    app.quit().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_data_folder_in_use_is_said() {
    let w = world().await;
    w.paired().await;
    let toolbox = FakeToolbox::new(Ends::Fetched);
    let app = w.gated(toolbox.clone());
    app.start().await;
    let _theirs = engine::engine::lock_data_dir(w.dir.path()).unwrap();
    assert_eq!(app.fetch_tools().await, Ok(()));
    let tools = tools_of(&app.view().borrow());
    assert_eq!(tools["state"], "failed");
    assert_eq!(tools["reason"], "busy");
    assert_eq!(toolbox.fetches(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_totals_are_those_of_the_pins_wanted() {
    let w = world().await;
    w.paired().await;
    let mine = tempfile::tempdir().unwrap();
    let own = Own {
        ffmpeg_dir: Some(mine.path().to_owned()),
        vips_dir: None,
    };
    // FFmpeg in a folder of one's own; libvips not downloaded yet.
    let tools = toolbox::locate(w.dir.path(), &own);
    for file in [&tools.ffmpeg, &tools.ffprobe] {
        std::fs::write(file, b"").unwrap();
    }
    std::fs::write(
        w.dir.path().join("settings.json"),
        serde_json::to_vec(&json!({ "ffmpegDir": own.ffmpeg_dir })).unwrap(),
    )
    .unwrap();
    let app = w.gated(FakeToolbox::new(Ends::Fetched));
    app.start().await;
    assert_eq!(tools_of(&app.view().borrow())["bytes"], VIPS_BYTES);
    let seen = record(&app);
    app.fetch_tools().await.unwrap();
    until(&app, "the engine", |v| v.screen == Screen::Work).await;
    let downloading = downloads(&seen);
    assert!(!downloading.is_empty());
    for view in &downloading {
        assert_eq!(view["total"], VIPS_BYTES, "{view}");
    }
    app.quit().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn download_again_downloads_and_keeps_the_copies_when_it_fails() {
    let w = world().await;
    w.paired().await;
    let toolbox = FakeToolbox::new(Ends::Fetched);
    let app = w.gated(toolbox.clone());
    app.start().await;
    app.fetch_tools().await.unwrap();
    until(&app, "the name", |v| {
        v.status.as_ref().and_then(|s| s.name.as_deref()) == Some(NAME)
    })
    .await;
    assert_eq!(*toolbox.fresh.lock().unwrap(), [false]);
    assert_eq!(tools_of(&app.view().borrow())["downloadFailed"], false);

    // Download again, which fails: the copies here are used again.
    toolbox.ends(Ends::Fails(FetchError::Unreachable("no".into())));
    app.fetch_tools().await.unwrap();
    assert_eq!(*toolbox.fresh.lock().unwrap(), [false, true], "afresh");
    let view = until(&app, "the engine again", |v| {
        v.status.as_ref().and_then(|s| s.name.as_deref()) == Some(NAME)
    })
    .await;
    let tools = tools_of(&view);
    assert_eq!(tools["state"], "ready");
    assert_eq!(tools["downloadFailed"], true);

    // One that succeeds says nothing more.
    toolbox.ends(Ends::Fetched);
    app.fetch_tools().await.unwrap();
    let view = until(&app, "the engine once more", |v| {
        v.status.as_ref().and_then(|s| s.name.as_deref()) == Some(NAME)
    })
    .await;
    assert_eq!(tools_of(&view)["downloadFailed"], false);
    app.quit().await;

    // A downloaded tool that does not start: Download fetches afresh.
    let home = w.dir.path().join("tools").join(toolbox::lock_id());
    toolbox.answer(
        &home,
        Err(Missing::DoesNotRun {
            tool: "ffmpeg".into(),
            detail: "it ended with an error".into(),
        }),
    );
    let again = w.gated(toolbox.clone());
    again.start().await;
    let tools = tools_of(&again.view().borrow());
    assert_eq!(
        (&tools["state"], &tools["reason"]),
        (&json!("missing"), &json!("tool"))
    );
    toolbox.answer(&home, Ok(()));
    again.fetch_tools().await.unwrap();
    assert_eq!(toolbox.fresh.lock().unwrap().last(), Some(&true));
    again.quit().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_tools_are_left_alone_while_a_job_is_in_hand() {
    let w = world().await;
    let pics = Pictures::new();
    let job = w.long_job(&pics).await;
    w.store
        .save(&Credentials {
            server: Url::parse(&w.server.uri()).unwrap(),
            key: KEY.into(),
            account: ACCOUNT.into(),
        })
        .unwrap();
    w.check_ins(move |n| answer((n == 0).then(|| job.clone())))
        .await;
    let toolbox = Arc::new(FakeToolbox::with(Ends::Fetched, true));
    let app = w.gated(toolbox.clone());
    app.start().await;
    until(&app, "the encode", encoding).await;

    assert_eq!(app.fetch_tools().await, Err("job".to_owned()));
    let mine = w.dir.path().to_string_lossy().into_owned();
    assert_eq!(
        app.set_tools_dirs(Some(mine), None).await,
        Err("job".to_owned())
    );
    assert_eq!(toolbox.fetches(), 0);
    assert!(
        !w.dir.path().join("settings.json").exists(),
        "nothing saved"
    );
    assert!(app.busy(), "the job goes on");
    assert_eq!(app.view().borrow().screen, Screen::Work);
    app.quit().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_job_arriving_while_the_tools_are_changed_is_left_alone() {
    for action in ["download", "folders"] {
        let w = world().await;
        let pics = Pictures::new();
        let job = w.long_job(&pics).await;
        w.store
            .save(&Credentials {
                server: Url::parse(&w.server.uri()).unwrap(),
                key: KEY.into(),
                account: ACCOUNT.into(),
            })
            .unwrap();
        // The first check-in is held open by the server, and brings the job.
        w.check_ins(move |n| {
            let reply = answer((n == 0).then(|| job.clone()));
            if n == 0 {
                reply.set_delay(Duration::from_millis(1500))
            } else {
                reply
            }
        })
        .await;
        let toolbox = Arc::new(FakeToolbox::with(Ends::Fetched, true));
        let app = w.gated(toolbox.clone());
        app.start().await;
        let out = tokio::time::timeout(Duration::from_secs(30), async {
            while w.requests_to(CHECK_IN).await == 0 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await;
        assert!(out.is_ok(), "{action}: the check-in is out");
        assert!(!app.busy(), "{action}: no job yet");

        // The command arrives while the check-in is out: it waits for the
        // answer, which brings a job, and is refused as with a job in hand.
        let mine = w.dir.path().to_string_lossy().into_owned();
        let refused = match action {
            "download" => app.fetch_tools().await,
            _ => app.set_tools_dirs(Some(mine), None).await,
        };
        assert_eq!(refused, Err("job".to_owned()), "{action}");
        assert_eq!(toolbox.fetches(), 0, "{action}: nothing downloaded");
        assert!(
            !w.dir.path().join("settings.json").exists(),
            "{action}: nothing saved"
        );
        // Nothing was cancelled: the job goes on.
        until(&app, "the encode", encoding).await;
        assert!(app.busy(), "{action}: the job goes on");
        assert_eq!(app.view().borrow().screen, Screen::Work);
        app.quit().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_change_of_folders_clears_a_failed_download() {
    let w = world().await;
    w.paired().await;
    let toolbox = FakeToolbox::new(Ends::Fetched);
    let app = w.gated(toolbox.clone());
    app.start().await;
    app.fetch_tools().await.unwrap();
    toolbox.ends(Ends::Fails(FetchError::Unreachable("no".into())));
    app.fetch_tools().await.unwrap();
    assert_eq!(tools_of(&app.view().borrow())["downloadFailed"], true);

    // A folder of one's own for FFmpeg, which passes: the failed download
    // is no longer what the tools are.
    let mine = tempfile::tempdir().unwrap();
    let own = Own {
        ffmpeg_dir: Some(mine.path().to_owned()),
        vips_dir: None,
    };
    write_tools(&toolbox::locate(w.dir.path(), &own));
    assert_eq!(
        app.set_tools_dirs(Some(mine.path().to_string_lossy().into_owned()), None)
            .await,
        Ok(())
    );
    let view = until(&app, "the engine again", |v| {
        v.status.as_ref().and_then(|s| s.name.as_deref()) == Some(NAME)
    })
    .await;
    let tools = tools_of(&view);
    assert_eq!(tools["state"], "ready");
    assert_eq!(tools["downloadFailed"], false);
    app.quit().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_key_refused_while_the_tools_are_changed_goes_back_to_connect() {
    for action in ["download", "folders"] {
        let w = world().await;
        w.store
            .save(&Credentials {
                server: Url::parse(&w.server.uri()).unwrap(),
                key: KEY.into(),
                account: ACCOUNT.into(),
            })
            .unwrap();
        // The first check-in is held open by the server, and refuses the key.
        w.check_ins(|_| {
            ResponseTemplate::new(401)
                .set_body_json(json!({ "error": "unauthorized" }))
                .set_delay(Duration::from_millis(1500))
        })
        .await;
        let toolbox = Arc::new(FakeToolbox::with(Ends::Fetched, true));
        let app = w.gated(toolbox.clone());
        app.start().await;
        let out = tokio::time::timeout(Duration::from_secs(30), async {
            while w.requests_to(CHECK_IN).await == 0 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await;
        assert!(out.is_ok(), "{action}: the check-in is out");

        // The command arrives while the check-in is out, as a command of
        // the window: a task of its own, never dropped.
        let mine = w.dir.path().to_string_lossy().into_owned();
        let command = tokio::spawn({
            let app = app.clone();
            async move {
                match action {
                    "download" => app.fetch_tools().await,
                    _ => app.set_tools_dirs(Some(mine), None).await,
                }
            }
        });
        let answered = tokio::time::timeout(Duration::from_secs(20), command).await;
        assert_eq!(
            answered.expect("the command answers").unwrap(),
            Ok(()),
            "{action}"
        );
        let view = until(&app, "Connect, saying why", |v| {
            v.screen == Screen::Connect && v.notice.as_deref() == Some("unauthorized")
        })
        .await;
        assert!(view.status.is_none(), "{action}");
        assert_eq!(state_of(&view), "ready", "{action}: the tools pass");
        assert!(w.stored().is_none(), "{action}: the key is forgotten");
        // The refused key is never sent again.
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(w.requests_to(CHECK_IN).await, 1, "{action}");
        tokio::time::timeout(Duration::from_secs(20), app.quit())
            .await
            .expect("quit returns");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn quit_returns_while_something_never_lets_go() {
    let w = world().await;
    w.paired().await;
    let toolbox = Arc::new(FakeToolbox::with(Ends::Fetched, true));
    toolbox.stuck.store(true, Ordering::SeqCst);
    let app = w.gated(toolbox.clone());
    // The look of the start holds `lifecycle` for ever, deaf to its cancel.
    let starting = tokio::spawn({
        let app = app.clone();
        async move { app.start().await }
    });
    let probed = tokio::time::timeout(Duration::from_secs(20), async {
        while toolbox.probed.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    assert!(probed.is_ok(), "the look has begun");
    let started = std::time::Instant::now();
    tokio::time::timeout(Duration::from_secs(30), app.quit())
        .await
        .expect("quit returns, past its bound");
    // The bound is the last resort: 10 seconds.
    assert!(
        started.elapsed() >= Duration::from_secs(9),
        "{:?}",
        started.elapsed()
    );
    assert!(!starting.is_finished(), "the holder never let go");
    starting.abort();
}

/// The app's own download of the pinned tools, as a first start meets it:
/// the real toolbox and the system's host in an empty data folder, no key.
/// Windows only (the tools are Windows programs); the `check` workflow runs it:
/// `cargo test -p lk-transcoder --test app -- --ignored --exact the_app_downloads_the_pinned_tools_for_real`.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "downloads the pinned FFmpeg and libvips (about 131 MB) and runs them; the Windows check runs it"]
async fn the_app_downloads_the_pinned_tools_for_real() {
    let _tools = support::alone().await;
    let data = tempfile::tempdir().unwrap();
    let app = App::new_with(
        Arc::new(Memory::default()),
        Arc::new(SystemHost::new()),
        ToolSource::Toolbox(Arc::new(Downloads)),
        data.path().to_owned(),
        "0.2.0".into(),
        GpuSearch::Found(None),
    );
    app.start().await;
    let tools = tools_of(&app.view().borrow());
    assert_eq!(tools["state"], "missing", "{tools}");
    assert_eq!(tools["reason"], Value::Null, "{tools}");
    let all: u64 = toolbox::pins().iter().map(|pin| pin.size).sum();
    assert_eq!(tools["bytes"], all);

    assert_eq!(app.fetch_tools().await, Ok(()));
    let view = app.view().borrow().clone();
    assert_eq!(state_of(&view), "ready", "{}", json(&view));
    assert_eq!(tools_of(&view)["downloadFailed"], false);
    // No key: no engine, and Connect is next.
    assert_eq!(view.screen, Screen::Connect);
    assert!(view.status.is_none());
    assert_eq!(view.notice, None);
    let home = data.path().join("tools").join(toolbox::lock_id());
    for file in [
        "ffmpeg/ffmpeg.exe",
        "ffmpeg/ffprobe.exe",
        "vips/bin/vips.exe",
        "ready.json",
    ] {
        assert!(home.join(file).is_file(), "{file} is in place");
    }
    tokio::time::timeout(Duration::from_secs(20), app.quit())
        .await
        .expect("quit returns");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_removed_right_after_the_download_is_named() {
    let w = world().await;
    w.paired().await;
    let toolbox = FakeToolbox::new(Ends::Removed);
    let app = w.gated(toolbox.clone());
    app.start().await;
    // Before any download, a file of the app's own that is not there is
    // simply the download not there.
    assert_eq!(tools_of(&app.view().borrow())["reason"], Value::Null);
    app.fetch_tools().await.unwrap();
    let tools = tools_of(&app.view().borrow());
    let ffprobe = toolbox::locate(w.dir.path(), &Own::default()).ffprobe;
    let name = ffprobe.file_name().unwrap().to_string_lossy().into_owned();
    assert_eq!(
        tools,
        json!({
            "state": "missing", "reason": "removed", "name": name,
            "bytes": FFMPEG_BYTES + VIPS_BYTES, "downloadFailed": false,
            "pins": tools["pins"], "ffmpegDir": null, "vipsDir": null,
        })
    );
    assert_ne!(app.view().borrow().screen, Screen::Work);
    // A start that finds it so later says only that the download is not there.
    app.quit().await;
    let again = w.gated(toolbox.clone());
    again.start().await;
    assert_eq!(tools_of(&again.view().borrow())["reason"], Value::Null);
}
