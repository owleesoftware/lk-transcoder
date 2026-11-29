//! The app layer as plain Rust: a `Memory` store, a fake `Host` and `wiremock`
//! in place of the server. The real credential store is never touched.

#[path = "../../crates/engine/tests/support/mod.rs"]
mod support;

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use engine::api::Credentials;
use engine::engine::GpuSearch;
use engine::host::Host;
use engine::settings::Limits;
use lk_transcoder_lib::app::{App, Screen, View};
use lk_transcoder_lib::store::{CredentialStore, Keyring, Memory, StoreError};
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
            "0.1.0".into(),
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
        "0.1.0".into(),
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
        Some("The picture is too large (2000 by 1000)")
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
