//! Everything the commands do, with no Tauri type in it: the key in its
//! store, the engine started and stopped, the app's settings, and the one
//! `View` the screens draw.
//!
//! Starting, connecting, clearing the cache, disconnecting and quitting run
//! one at a time, so a new engine never starts on the data directory while an
//! old one is still stopping.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use engine::api::{ApiError, Credentials, pair};
use engine::code::{CodeError, parse_code};
use engine::engine::{Config, Connection, Engine, GpuSearch, Handle, Status, Tuning};
use engine::host::Host;
use engine::settings::{self, Limits};
use engine::tools::Tools;
use serde::Serialize;
use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::store::CredentialStore;

/// How often the engine checks in.
const CHECK_IN_EVERY: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Screen {
    Connect,
    Work,
}

/// What the screens draw. It holds nothing secret: `status` is the engine's
/// own, which has the server's host and never the key.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct View {
    pub screen: Screen,
    /// The engine's status while it runs; `None` on Connect.
    pub status: Option<Status>,
    pub version: String,
    /// Why Connect is shown, as a word (`unauthorized`, `data_dir`, `unreadable`), or `None`.
    pub notice: Option<String>,
}

/// The engine that runs, with the task that copies its status into the view.
struct Running {
    /// Which start this is: a status of an engine since stopped is never shown.
    run: u64,
    /// Shared only with `clear_cache`, which holds `lifecycle` while it has a
    /// clone, so whoever holds `lifecycle` is its only owner.
    handle: Arc<Handle>,
    forward: JoinHandle<()>,
}

struct Inner {
    store: Arc<dyn CredentialStore>,
    host: Arc<dyn Host>,
    tools: Tools,
    data_dir: PathBuf,
    version: String,
    /// How each engine started looks for a GPU: the trials, but in tests.
    gpu_search: GpuSearch,
    view: watch::Sender<View>,
    /// Held by each step that starts, stops or uses the engine.
    lifecycle: tokio::sync::Mutex<()>,
    /// Read without waiting (`set_paused`, `busy`); changed under `lifecycle`.
    /// A view of the engine is published only while holding this lock.
    running: Mutex<Option<Running>>,
    runs: AtomicU64,
}

#[derive(Clone)]
pub struct App {
    inner: Arc<Inner>,
}

impl App {
    pub fn new(
        store: Arc<dyn CredentialStore>,
        host: Arc<dyn Host>,
        tools: Tools,
        data_dir: PathBuf,
        version: String,
    ) -> App {
        App::new_with(store, host, tools, data_dir, version, GpuSearch::Trials)
    }

    /// `new`, with each engine looking for a GPU as `gpu_search` says: tests
    /// that are not about the GPU skip its trials.
    #[doc(hidden)]
    pub fn new_with(
        store: Arc<dyn CredentialStore>,
        host: Arc<dyn Host>,
        tools: Tools,
        data_dir: PathBuf,
        version: String,
        gpu_search: GpuSearch,
    ) -> App {
        let (view, _) = watch::channel(View {
            screen: Screen::Connect,
            status: None,
            version: version.clone(),
            notice: None,
        });
        App {
            inner: Arc::new(Inner {
                store,
                host,
                tools,
                data_dir,
                version,
                gpu_search,
                view,
                lifecycle: tokio::sync::Mutex::new(()),
                running: Mutex::new(None),
                runs: AtomicU64::new(0),
            }),
        }
    }

    /// Starts the engine with the key kept, if there is one.
    pub async fn start(&self) {
        let _turn = self.inner.lifecycle.lock().await;
        if self.inner.is_running() {
            return;
        }
        match self.inner.store.load() {
            Ok(Some(credentials)) => {
                if self.inner.start_engine(credentials).is_err() {
                    self.inner.show_connect(Some("data_dir"));
                }
            }
            Ok(None) => self.inner.show_connect(None),
            // The entry is there but cannot be read: a new code replaces it.
            Err(_) => self.inner.show_connect(Some("unreadable")),
        }
    }

    pub fn view(&self) -> watch::Receiver<View> {
        self.inner.view.subscribe()
    }

    /// Parses the code, pairs, keeps the key, starts the engine. The error is
    /// a word: `connected` (an engine already runs, and is left alone),
    /// `empty`, `no_token`, `bad_address`, `not_secure`, `invalid_code`,
    /// `unreachable`, `store` or `data_dir`.
    pub async fn connect(&self, code: &str) -> Result<(), String> {
        let _turn = self.inner.lifecycle.lock().await;
        if self.inner.is_running() {
            return Err("connected".to_owned());
        }
        let code = parse_code(code).map_err(|e| code_word(&e).to_owned())?;
        let (credentials, _) = pair(&code).await.map_err(|e| pair_word(&e).to_owned())?;
        // Whatever was kept before, readable or not, gives way to the new key.
        let _ = self.inner.store.clear();
        self.inner
            .store
            .save(&credentials)
            .map_err(|_| "store".to_owned())?;
        // The key stays kept when the engine cannot start: the next launch
        // tries again.
        self.inner
            .start_engine(credentials)
            .map_err(|_| "data_dir".to_owned())
    }

    /// Says in the next check-in whether the app takes new work.
    pub fn set_paused(&self, paused: bool) {
        if let Some(running) = self.inner.running().as_ref() {
            running.handle.set_paused(paused);
        }
    }

    /// Keeps the switch "Always encode in software" in `settings.json` and
    /// gives it to the engine, for the jobs that start from now on. The error
    /// is the word `settings`: it was not saved, and nothing changed.
    pub fn set_force_software(&self, on: bool) -> Result<(), String> {
        // Held while saving, so that two quick changes are kept in order.
        let running = self.inner.running();
        let mut kept = settings::load(&self.inner.data_dir);
        kept.force_software = on;
        settings::save(&self.inner.data_dir, &kept).map_err(|_| "settings".to_owned())?;
        if let Some(running) = running.as_ref() {
            running.handle.set_force_software(on);
        }
        Ok(())
    }

    /// Keeps the five limits of this device in `settings.json` and gives them
    /// to the engine, for the jobs that start from now on. The error is a
    /// word: `limits` (a value outside 1 to 1,000,000) or `settings` (it was
    /// not saved); either way nothing changed.
    pub fn set_limits(&self, limits: Limits) -> Result<(), String> {
        if !limits.valid() {
            return Err("limits".to_owned());
        }
        let running = self.inner.running();
        let mut kept = settings::load(&self.inner.data_dir);
        kept.limits = limits;
        settings::save(&self.inner.data_dir, &kept).map_err(|_| "settings".to_owned())?;
        if let Some(running) = running.as_ref() {
            running.handle.set_limits(limits);
        }
        Ok(())
    }

    /// Removes the cached originals but the job in hand's; answers the bytes freed.
    pub async fn clear_cache(&self) -> u64 {
        let _turn = self.inner.lifecycle.lock().await;
        let handle = self.inner.running().as_ref().map(|r| r.handle.clone());
        match handle {
            Some(handle) => handle.clear_cache().await,
            None => 0,
        }
    }

    /// Stops the engine, forgets the key and shows Connect.
    pub async fn disconnect(&self) {
        let _turn = self.inner.lifecycle.lock().await;
        self.inner.stop_engine().await;
        // A key the store cannot remove is still not used by this run; the
        // next launch would find it, which is all that can be done.
        let _ = self.inner.store.clear();
        self.inner.show_connect(None);
    }

    /// Whether a job is in hand.
    pub fn busy(&self) -> bool {
        self.inner
            .view
            .borrow()
            .status
            .as_ref()
            .is_some_and(|s| s.job.is_some())
    }

    /// Stops the engine: the job in hand is cancelled and reports nothing.
    pub async fn quit(&self) {
        let _turn = self.inner.lifecycle.lock().await;
        self.inner.stop_engine().await;
    }
}

fn code_word(error: &CodeError) -> &'static str {
    match error {
        CodeError::Empty => "empty",
        CodeError::NoToken => "no_token",
        CodeError::BadAddress => "bad_address",
        CodeError::NotSecure => "not_secure",
    }
}

/// The server refused the token (spent, unknown, expired), or could not be asked.
fn pair_word(error: &ApiError) -> &'static str {
    match error {
        ApiError::Refused { .. } | ApiError::Unauthorized => "invalid_code",
        ApiError::Gone | ApiError::Unreachable(_) | ApiError::Unreadable => "unreachable",
    }
}

impl Inner {
    fn running(&self) -> std::sync::MutexGuard<'_, Option<Running>> {
        self.running.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn is_running(&self) -> bool {
        self.running().is_some()
    }

    /// Publishes a view when it differs from the one shown.
    fn publish(&self, view: View) {
        self.view.send_if_modified(|shown| {
            let changed = *shown != view;
            *shown = view;
            changed
        });
    }

    fn show_connect(&self, notice: Option<&str>) {
        self.publish(View {
            screen: Screen::Connect,
            status: None,
            version: self.version.clone(),
            notice: notice.map(str::to_owned),
        });
    }

    fn work(&self, status: Status) -> View {
        View {
            screen: Screen::Work,
            status: Some(status),
            version: self.version.clone(),
            notice: None,
        }
    }

    /// Under `lifecycle`, with no engine running.
    fn start_engine(
        self: &Arc<Self>,
        credentials: Credentials,
    ) -> Result<(), engine::engine::StartError> {
        let handle = Engine::start_with(
            Config {
                credentials,
                app_version: self.version.clone(),
                data_dir: self.data_dir.clone(),
                tools: self.tools.clone(),
                check_in_every: CHECK_IN_EVERY,
            },
            self.host.clone(),
            Tuning {
                gpu: self.gpu_search,
                ..Tuning::default()
            },
        )?;
        let run = self.runs.fetch_add(1, Ordering::SeqCst) + 1;
        let status = handle.status();
        let mut running = self.running();
        self.publish(self.work(status.borrow().clone()));
        let forward = tokio::spawn(forward(Arc::downgrade(self), run, status));
        *running = Some(Running {
            run,
            handle: Arc::new(handle),
            forward,
        });
        Ok(())
    }

    /// Under `lifecycle`: stops the engine, if one runs, and waits for it to end.
    async fn stop_engine(&self) {
        let Some(running) = self.running().take() else {
            return;
        };
        running.forward.abort();
        stop(running.handle).await;
    }

    /// The engine `run` was refused its key: it is stopped, the key is
    /// forgotten and Connect says why.
    async fn unauthorized(&self, run: u64) {
        let _turn = self.lifecycle.lock().await;
        let running = {
            let mut running = self.running();
            if running.as_ref().map(|r| r.run) != Some(run) {
                return;
            }
            running.take().expect("the engine of this run")
        };
        // `forward` is the task running this: it ends when this returns.
        stop(running.handle).await;
        let _ = self.store.clear();
        self.show_connect(Some("unauthorized"));
    }
}

/// Stops the engine and waits for its loop to end. The handle has no other
/// owner when this is called under `lifecycle`.
async fn stop(handle: Arc<Handle>) {
    match Arc::try_unwrap(handle) {
        Ok(handle) => handle.stop().await,
        // Not reached; dropped, the handle still ends the loop.
        Err(handle) => drop(handle),
    }
}

/// Copies each status of the engine `run` into the view while it is the
/// engine that runs, and turns an `unauthorized` into Connect.
async fn forward(inner: std::sync::Weak<Inner>, run: u64, mut status: watch::Receiver<Status>) {
    loop {
        let current = status.borrow_and_update().clone();
        let Some(app) = inner.upgrade() else {
            return;
        };
        if current.connection == Connection::Unauthorized {
            app.unauthorized(run).await;
            return;
        }
        {
            let running = app.running();
            if running.as_ref().map(|r| r.run) != Some(run) {
                return;
            }
            app.publish(app.work(current));
        }
        drop(app);
        if status.changed().await.is_err() {
            return;
        }
    }
}
