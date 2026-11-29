//! The app layer as plain Rust: a `Memory` store, a fake `Host` and `wiremock`
//! in place of the server. The real credential store is never touched.

#[path = "../../crates/engine/tests/support/mod.rs"]
mod support;

use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use engine::api::Credentials;
use engine::host::Host;
use engine::tools::Tools;
use lk_transcoder_lib::app::{App, Screen, View};
use lk_transcoder_lib::store::{CredentialStore, Memory, StoreError};
use serde_json::{Value, json};
use support::Pictures;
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
        App::new(
            store,
            Arc::new(PlentyOfSpace),
            Tools::on_path(),
            self.dir.path().to_owned(),
            "0.1.0".into(),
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
    let app = App::new(
        w.store.clone(),
        Arc::new(PlentyOfSpace),
        Tools::on_path(),
        file,
        "0.1.0".into(),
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
