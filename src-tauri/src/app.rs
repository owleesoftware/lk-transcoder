//! Everything the commands do, with no Tauri type in it: the tools gate, the
//! key in its store, the engine started and stopped, the app's settings, and
//! the one `View` the screens draw.
//!
//! Starting, connecting, fetching the tools, changing their folders, clearing
//! the cache, changing the scratch folder, disconnecting and quitting run one
//! at a time, so a new engine never starts on the data directory while an old
//! one is still stopping, and the tools are never fetched while an engine
//! runs.
//!
//! The scratch root holds the originals downloaded and the work folder: the
//! data folder itself, or `lightkeeper-transcoder` inside the folder the
//! person chose (`scratchDir`). Before an engine starts there, the app makes
//! it and proves it can write there; a chosen folder that fails holds the
//! engine (`view.scratch.unusable`), and the app never falls back to the data
//! folder by itself.
//!
//! The gate: with a `Toolbox`, no engine is started until the tools pass its
//! probe. Until then the view's `tools` says why (`missing`), and a download
//! is asked for (`fetch_tools`) or folders of one's own are given
//! (`set_tools_dirs`). The download holds the data folder's lock, the one
//! each engine takes as it starts, for its whole length; no engine runs
//! meanwhile. A tool that vanishes while the engine runs stops its check-ins
//! (the engine asks before each one), and once no job is in hand the engine
//! is stopped and the gate looks again.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use engine::api::{ApiError, Credentials, pair};
use engine::cache::Cache;
use engine::code::{CodeError, parse_code};
use engine::drives::{self, ChooseError};
use engine::engine::{
    CheckedAgain, Config, Connection, Engine, GpuSearch, Handle, StartError, Status, ToolsPresent,
    Tuning, lock_data_dir, prove_writable,
};
use engine::host::Host;
use engine::settings::{self, Limits};
use engine::toolbox::{self, FetchError, Missing, Own, Pin};
use engine::tools::Tools;
use serde::Serialize;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::store::CredentialStore;

const CHECK_IN_EVERY: Duration = Duration::from_secs(5);
/// How often folders of one's own that did not pass are looked at again.
const LOOK_EVERY: Duration = Duration::from_secs(5);
/// The last resort of a quit: how long it waits for the engine to stop and
/// for whatever holds `lifecycle` to let go, before the app ends anyway.
const QUIT_LIMIT: Duration = Duration::from_secs(10);

/// The notice of Connect after the server refused the key.
const UNAUTHORIZED: &str = "unauthorized";
/// The folder of the app's own inside a scratch folder chosen: the app never
/// works directly in the chosen one, whose `work` may be the person's.
// Stays the old name on purpose: chosen folders already hold it.
const SCRATCH_FOLDER: &str = "lightkeeper-transcoder";

pub type BoxFuture<'a, T> = std::pin::Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// What the gate asks of the tools: the engine's `toolbox`, which tests
/// replace.
pub trait Toolbox: Send + Sync {
    fn pins(&self) -> Vec<Pin> {
        toolbox::pins()
    }

    fn locate(&self, data_dir: &Path, own: &Own) -> Tools {
        toolbox::locate(data_dir, own)
    }

    fn present(&self, tools: &Tools) -> Result<(), Missing> {
        toolbox::present(tools)
    }

    fn probe<'a>(
        &'a self,
        tools: &'a Tools,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<(), Missing>> {
        Box::pin(toolbox::probe(tools, cancel))
    }

    /// Called with the data folder's lock held. `fresh` downloads again even
    /// a copy that reads as ready.
    #[allow(clippy::too_many_arguments)]
    fn fetch<'a>(
        &'a self,
        data_dir: &'a Path,
        own: &'a Own,
        fresh: bool,
        host: &'a dyn Host,
        version: &'a str,
        progress: &'a (dyn Fn(u64, u64) + Sync),
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<(), FetchError>> {
        Box::pin(toolbox::fetch(
            data_dir, own, fresh, host, version, progress, cancel,
        ))
    }

    /// How often folders of one's own that did not pass are looked at again.
    fn look_every(&self) -> Duration {
        LOOK_EVERY
    }
}

/// The app's toolbox: the pinned downloads of `tools.lock.json`.
pub struct Downloads;

impl Toolbox for Downloads {}

pub enum ToolSource {
    /// These, with no gate: the tests' and a debug build's (the environment's).
    Fixed(Tools),
    /// The toolbox's, behind the gate.
    Toolbox(Arc<dyn Toolbox>),
}

impl From<Tools> for ToolSource {
    fn from(tools: Tools) -> ToolSource {
        ToolSource::Fixed(tools)
    }
}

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
    /// The tools gate: anything but `ready` is shown before Connect or Work.
    pub tools: ToolsView,
    pub scratch: ScratchView,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScratchView {
    /// As the person gave it; `None` is the app's own data folder.
    pub dir: Option<String>,
    /// The folder in use, which the page shows: the scratch root, so the
    /// data folder itself or the app's own folder inside the one chosen.
    pub root: String,
    /// The engine was not started: the scratch root in the folder chosen
    /// could not be made or written to. Shown instead of Work.
    pub unusable: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolsView {
    #[serde(flatten)]
    pub state: ToolsState,
    /// None with fixed tools.
    pub pins: Vec<PinView>,
    /// As the person gave them; `None` is the app's own download.
    pub ffmpeg_dir: Option<String>,
    pub vips_dir: Option<String>,
    /// The last download, asked for with working tools in place, failed:
    /// those tools are still used.
    pub download_failed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "camelCase")]
pub enum ToolsState {
    Checking,
    /// `reason` is `file`, `tool` or `encoder`, and `name` the file (its
    /// name only), the tool or the encoder; both `None` when the download is
    /// simply not there. `removed`, with the file's name: a file of the
    /// download was gone at the look right after a download that went well
    /// (an antivirus program took it). `bytes` is what a download would
    /// fetch.
    Missing {
        reason: Option<&'static str>,
        name: Option<String>,
        bytes: u64,
    },
    Downloading {
        done: u64,
        total: u64,
    },
    /// `reason` is `unreachable`, `refused` (with `name`, the pin whose
    /// address the server refused), `notTheFile`, `noSpace` (with `needs`,
    /// the bytes the disk must have free), `unpack`, or `busy` (another copy
    /// of the app holds the data folder's lock).
    Failed {
        reason: &'static str,
        #[serde(skip_serializing_if = "Option::is_none")]
        needs: Option<u64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
    Ready,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PinView {
    /// `ffmpeg` or `libvips`.
    pub name: String,
    pub version: String,
    pub licence: String,
    /// The host and path of its address.
    pub from: String,
}

impl From<&Pin> for PinView {
    fn from(pin: &Pin) -> PinView {
        let from = url::Url::parse(&pin.url)
            .map(|url| format!("{}{}", url.host_str().unwrap_or_default(), url.path()))
            .unwrap_or_default();
        PinView {
            name: pin.name.to_owned(),
            version: pin.version.clone(),
            licence: pin.licence.clone(),
            from,
        }
    }
}

#[derive(Debug)]
enum Failure {
    Fetch(FetchError),
    /// Another copy of the app holds the data folder's lock.
    Busy,
}

fn failed(failure: &Failure) -> ToolsState {
    let (reason, needs, name) = match failure {
        Failure::Busy => ("busy", None, None),
        Failure::Fetch(FetchError::NoSpace { needs, .. }) => ("noSpace", Some(*needs), None),
        Failure::Fetch(FetchError::Unreachable(_)) => ("unreachable", None, None),
        Failure::Fetch(FetchError::Refused { name, .. }) => ("refused", None, Some(name.clone())),
        Failure::Fetch(FetchError::NotTheFile) => ("notTheFile", None, None),
        Failure::Fetch(FetchError::Unpack(_) | FetchError::Cancelled) => ("unpack", None, None),
    };
    ToolsState::Failed {
        reason,
        needs,
        name,
    }
}

/// The download under way: its cancel, and its end, which a second call
/// waits for.
struct Fetching {
    cancel: CancellationToken,
    ended: watch::Receiver<bool>,
}

/// Held by the call that downloads: dropped, however that call ends, the
/// download is no longer under way and those waiting for it go on.
struct Registered<'a> {
    inner: &'a Inner,
    ended: watch::Sender<bool>,
}

impl Drop for Registered<'_> {
    fn drop(&mut self) {
        *self.inner.fetching() = None;
        let _ = self.ended.send(true);
    }
}

fn shown(dir: &Option<PathBuf>) -> Option<String> {
    dir.as_ref().map(|dir| dir.to_string_lossy().into_owned())
}

fn scratch_root(data_dir: &Path, chosen: Option<&Path>) -> PathBuf {
    match chosen {
        Some(chosen) => chosen.join(SCRATCH_FOLDER),
        None => data_dir.to_owned(),
    }
}

fn scratch_view(data_dir: &Path, chosen: &Option<PathBuf>) -> ScratchView {
    ScratchView {
        dir: shown(chosen),
        root: scratch_root(data_dir, chosen.as_deref())
            .to_string_lossy()
            .into_owned(),
        unusable: false,
    }
}

/// Clears the scratch root `old` that is no longer used, once the engine
/// works in `new`: its originals (the cache's own files only) and its `work`
/// folder, then, when it is a folder of the app's making (`made`), its lock
/// and `old` itself when left empty. The two are compared as the system
/// resolves them: the same place under another spelling is not cleared.
/// Nothing that holds `new` is removed, nor anything else; a place that
/// cannot be reached (its drive is gone) is left alone.
fn clear_old_scratch(old: &Path, made: bool, new: &Path) {
    let (Ok(old), Ok(new)) = (std::fs::canonicalize(old), std::fs::canonicalize(new)) else {
        return;
    };
    if old == new {
        return;
    }
    let (old, new) = (old.as_path(), new.as_path());
    let originals = old.join("originals");
    if !new.starts_with(&originals)
        && originals.is_dir()
        && let Ok(cache) = Cache::open(old)
    {
        let _ = cache.clear(None);
        let _ = std::fs::remove_dir(&originals);
    }
    let work = old.join("work");
    if !new.starts_with(&work) {
        let _ = std::fs::remove_dir_all(&work);
    }
    if made && !new.starts_with(old) {
        // The lock is the app's own: a root that holds nothing else is empty.
        let _ = std::fs::remove_file(old.join(LOCK_FILE));
        let _ = std::fs::remove_dir(old);
    }
}

/// The lock file the engine keeps in a scratch root of its own.
const LOCK_FILE: &str = "lock";

/// A folder as given: empty is none, and only a whole path is taken.
fn folder(given: Option<String>) -> Result<Option<PathBuf>, String> {
    match given
        .as_deref()
        .map(str::trim)
        .filter(|text| !text.is_empty())
    {
        None => Ok(None),
        Some(text) => {
            let path = PathBuf::from(text);
            if path.is_absolute() {
                Ok(Some(path))
            } else {
                Err("folder".to_owned())
            }
        }
    }
}

/// Whether the gate found the app's own copy there but not working: a tool
/// of the download that does not start, or a downloaded FFmpeg without an
/// encoder. A download asked for then is made afresh.
fn download_broken(state: &ToolsState, own: &Own) -> bool {
    let ToolsState::Missing {
        reason: Some(reason),
        name,
        ..
    } = state
    else {
        return false;
    };
    match (*reason, name.as_deref()) {
        ("tool", Some("vips" | "vipsheader")) => own.vips_dir.is_none(),
        ("tool", Some(_)) | ("encoder", _) => own.ffmpeg_dir.is_none(),
        _ => false,
    }
}

/// What came before a look of the gate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Looked {
    /// A download that went well: a file of it missing now was removed.
    Fetched,
    /// Anything else: a start, a change of folders, a look again.
    Again,
}

/// The engine that runs, with the task that copies its status into the view.
struct Running {
    /// Which start this is: a status of an engine since stopped is never shown.
    run: u64,
    /// Shared only with `clear_cache` and `check_in_again`, which hold
    /// `lifecycle` while they have a clone, so whoever holds `lifecycle` is
    /// its only owner.
    handle: Arc<Handle>,
    forward: JoinHandle<()>,
}

struct Inner {
    store: Arc<dyn CredentialStore>,
    host: Arc<dyn Host>,
    source: ToolSource,
    /// The tools that passed the gate last, which an engine is started with.
    ready: Mutex<Option<Tools>>,
    data_dir: PathBuf,
    version: String,
    /// How each engine started looks for a GPU: the trials, but in tests.
    gpu_search: GpuSearch,
    view: watch::Sender<View>,
    /// Held by each step that starts, stops or uses the engine, and by the
    /// gate's looks and the download.
    lifecycle: tokio::sync::Mutex<()>,
    /// Read without waiting (`set_paused`, `busy`); changed under `lifecycle`.
    /// A view of the engine is published only while holding this lock.
    running: Mutex<Option<Running>>,
    runs: AtomicU64,
    /// Cancelled by `quit`: the download and the probe under way end, and
    /// none starts again.
    closing: CancellationToken,
    /// The download under way: one at a time.
    fetching: Mutex<Option<Fetching>>,
    /// The probe under way, cancelled when the folders change.
    probing: Mutex<CancellationToken>,
    /// The task that looks again at folders of one's own has been started.
    watching: AtomicBool,
}

#[derive(Clone)]
pub struct App {
    inner: Arc<Inner>,
}

impl App {
    pub fn new(
        store: Arc<dyn CredentialStore>,
        host: Arc<dyn Host>,
        tools: impl Into<ToolSource>,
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
        tools: impl Into<ToolSource>,
        data_dir: PathBuf,
        version: String,
        gpu_search: GpuSearch,
    ) -> App {
        let source = tools.into();
        let kept = settings::load(&data_dir);
        let (state, pins) = match &source {
            // The gate is passed: nothing is downloaded.
            ToolSource::Fixed(_) => (ToolsState::Ready, Vec::new()),
            ToolSource::Toolbox(toolbox) => (
                ToolsState::Checking,
                toolbox.pins().iter().map(PinView::from).collect(),
            ),
        };
        let (view, _) = watch::channel(View {
            screen: Screen::Connect,
            status: None,
            version: version.clone(),
            notice: None,
            tools: ToolsView {
                state,
                pins,
                ffmpeg_dir: shown(&kept.ffmpeg_dir),
                vips_dir: shown(&kept.vips_dir),
                download_failed: false,
            },
            scratch: scratch_view(&data_dir, &kept.scratch_dir),
        });
        App {
            inner: Arc::new(Inner {
                store,
                host,
                source,
                ready: Mutex::new(None),
                data_dir,
                version,
                gpu_search,
                view,
                lifecycle: tokio::sync::Mutex::new(()),
                running: Mutex::new(None),
                runs: AtomicU64::new(0),
                closing: CancellationToken::new(),
                fetching: Mutex::new(None),
                probing: Mutex::new(CancellationToken::new()),
                watching: AtomicBool::new(false),
            }),
        }
    }

    /// Looks for the tools, then starts the engine with the key kept, if
    /// there is one.
    pub async fn start(&self) {
        self.inner.watch_folders();
        let _turn = self.inner.lifecycle.lock().await;
        if self.inner.is_running() {
            return;
        }
        if let Some(tools) = self.inner.look().await {
            self.inner.go_on(tools);
        }
    }

    pub fn view(&self) -> watch::Receiver<View> {
        self.inner.view.subscribe()
    }

    /// Parses the code, pairs, keeps the key, starts the engine. The error is
    /// a word: `connected` (an engine already runs, and is left alone),
    /// `tools` (they have not passed the gate), `empty`, `no_token`,
    /// `bad_address`, `not_secure`, `invalid_code`, `unreachable`, `store` or
    /// `data_dir`.
    pub async fn connect(&self, code: &str) -> Result<(), String> {
        let _turn = self.inner.lifecycle.lock().await;
        if self.inner.is_running() {
            return Err("connected".to_owned());
        }
        let Some(tools) = self.inner.ready().clone() else {
            return Err("tools".to_owned());
        };
        let code = parse_code(code).map_err(|e| code_word(&e).to_owned())?;
        let (credentials, _) = pair(&code).await.map_err(|e| pair_word(&e).to_owned())?;
        // Whatever was kept before, readable or not, gives way to the new key.
        let _ = self.inner.store.clear();
        self.inner
            .store
            .save(&credentials)
            .map_err(|_| "store".to_owned())?;
        // The key stays kept when the engine cannot start: the next launch
        // tries again. A scratch folder that cannot be used is shown in
        // place of Work, which says so.
        match self.inner.start_engine(credentials, tools) {
            Ok(()) => Ok(()),
            Err(NotStarted::Scratch) => {
                self.inner.show_unusable();
                Ok(())
            }
            Err(NotStarted::Engine) => Err("data_dir".to_owned()),
        }
    }

    /// Downloads the tools that are not a folder of one's own (`Download`,
    /// `Try again`, and `Download again` in Settings, which stops the engine
    /// first), holding the data folder's lock, then looks at them and goes
    /// on. Returns when the download has ended; its progress is in the view.
    ///
    /// One download at a time: a call while one is under way starts nothing
    /// and returns when that one ends. Asked for while the files are there
    /// (from Work, or when the app's own copy did not run), it downloads
    /// them afresh; when that fails, the copy in place is used again. The
    /// error is the word `job`: a job is in hand, or the check-in that was
    /// out when this was asked brought one, and nothing changed.
    pub async fn fetch_tools(&self) -> Result<(), String> {
        let ToolSource::Toolbox(toolbox) = &self.inner.source else {
            return Ok(());
        };
        let registered = {
            let mut fetching = self.inner.fetching();
            match fetching.as_ref() {
                Some(under_way) => Err(under_way.ended.clone()),
                None if self.inner.job_in_hand() => return Err("job".to_owned()),
                None => {
                    let cancel = self.inner.closing.child_token();
                    let (ended, waits) = watch::channel(false);
                    *fetching = Some(Fetching {
                        cancel: cancel.clone(),
                        ended: waits,
                    });
                    Ok((cancel, ended))
                }
            }
        };
        let (cancel, ended) = match registered {
            Ok(registered) => registered,
            Err(mut under_way) => {
                let _ = under_way.wait_for(|ended| *ended).await;
                return Ok(());
            }
        };
        let _registered = Registered {
            inner: &self.inner,
            ended,
        };
        let _turn = self.inner.lifecycle.lock().await;
        if cancel.is_cancelled() {
            return Ok(());
        }
        if self.inner.job_in_hand() {
            return Err("job".to_owned());
        }
        let state = self.inner.view.borrow().tools.state.clone();
        let own = self.inner.own();
        let in_place = state == ToolsState::Ready;
        let fresh = in_place || download_broken(&state, &own);
        // A check-in out may still bring a job: then nothing changes.
        if !self.inner.leave_work().await {
            return Err("job".to_owned());
        }
        self.inner
            .publish(|view| view.tools.download_failed = false);
        match self
            .inner
            .fetch(toolbox.as_ref(), &own, fresh, &cancel)
            .await
        {
            Ok(()) => {
                if let Some(tools) = self.inner.look_after(Looked::Fetched).await {
                    self.inner.go_on(tools);
                }
            }
            Err(Failure::Fetch(FetchError::Cancelled)) => self.inner.look_and_go_on().await,
            Err(failure) => {
                // The copy in place, which worked, is still there.
                let kept = if in_place {
                    self.inner.look().await
                } else {
                    None
                };
                match kept {
                    Some(tools) => {
                        self.inner.publish(|view| view.tools.download_failed = true);
                        self.inner.go_on(tools);
                    }
                    None => self.inner.set_state(failed(&failure)),
                }
            }
        }
        Ok(())
    }

    /// Ends the download under way: the gate then shows what is missing.
    pub fn cancel_fetch_tools(&self) {
        if let Some(under_way) = self.inner.fetching().as_ref() {
            under_way.cancel.cancel();
        }
    }

    /// Keeps the folders of one's own copy of FFmpeg and of libvips in
    /// `settings.json` (empty or `None` is the app's download), then the gate
    /// looks again at once: the engine is stopped and started again with the
    /// new tools, or not while they do not pass. The error is a word: `folder`
    /// (not a whole path), `job` (a job is in hand, or the check-in out
    /// brought one) or `settings` (it was not saved); in each case nothing
    /// changed.
    pub async fn set_tools_dirs(
        &self,
        ffmpeg_dir: Option<String>,
        vips_dir: Option<String>,
    ) -> Result<(), String> {
        let (ffmpeg_dir, vips_dir) = (folder(ffmpeg_dir)?, folder(vips_dir)?);
        let kept = settings::load(&self.inner.data_dir);
        if kept.ffmpeg_dir == ffmpeg_dir && kept.vips_dir == vips_dir && self.inner.is_running() {
            return Ok(());
        }
        if self.inner.job_in_hand() {
            return Err("job".to_owned());
        }
        // A probe or a download of the folders before ends at once: they are
        // no longer the ones asked for.
        self.inner.probing().cancel();
        self.cancel_fetch_tools();
        let _turn = self.inner.lifecycle.lock().await;
        // The engine stops before anything is saved; a check-in out may
        // still bring a job, and then nothing changes.
        if !self.inner.leave_work().await {
            return Err("job".to_owned());
        }
        let saved = {
            // Held while saving, as the other settings are, so that a change
            // of one of them meanwhile is not lost.
            let _running = self.inner.running();
            settings::update(&self.inner.data_dir, |kept| {
                kept.ffmpeg_dir = ffmpeg_dir;
                kept.vips_dir = vips_dir;
            })
        };
        let Ok(kept) = saved else {
            // The engine stopped and a look cancelled above answered nothing:
            // the gate looks again, so that it is never left on what it
            // showed then.
            self.inner.look_and_go_on().await;
            return Err("settings".to_owned());
        };
        self.inner.publish(|view| {
            view.tools.ffmpeg_dir = shown(&kept.ffmpeg_dir);
            view.tools.vips_dir = shown(&kept.vips_dir);
            // The failed download is no longer what the tools are.
            view.tools.download_failed = false;
        });
        self.inner.look_and_go_on().await;
        Ok(())
    }

    /// Keeps the scratch folder in `settings.json` (empty or `None` is the
    /// app's own data folder) and starts the engine there through the gate.
    /// The error is a word, and with it nothing changed: `folder` (not a
    /// whole path), `job` (a job is in hand, or the check-in out brought
    /// one), `unusable` (the app's folder in it cannot be made or written
    /// to, or the engine refused it: a file in its way, another copy of the
    /// app using it; the setting is then put back and the engine started
    /// again where it was) or `settings` (it was not saved). Only once the
    /// engine works in the new place are the old place's originals and work
    /// folder removed (a cache: nothing is copied across), and the app's
    /// folder there too when it is left empty; the same place under another
    /// spelling is not cleared.
    pub async fn set_scratch_dir(&self, dir: Option<String>) -> Result<(), String> {
        let chosen = folder(dir)?;
        if settings::load(&self.inner.data_dir).scratch_dir == chosen && self.inner.is_running() {
            return Ok(());
        }
        if self.inner.job_in_hand() {
            return Err("job".to_owned());
        }
        let _turn = self.inner.lifecycle.lock().await;
        // The engine stops before anything is made or saved; a check-in out
        // may still bring a job, and then nothing changes.
        if !self.inner.leave_work().await {
            return Err("job".to_owned());
        }
        let root = scratch_root(&self.inner.data_dir, chosen.as_deref());
        if prove_writable(&root).is_err() {
            // Started again with what was kept.
            self.inner.look_and_go_on().await;
            return Err("unusable".to_owned());
        }
        let Ok(before) = self.inner.save_scratch(chosen) else {
            self.inner.look_and_go_on().await;
            return Err("settings".to_owned());
        };
        self.inner.look_and_go_on().await;
        if self.inner.view.borrow().scratch.unusable {
            // The engine refused the new place (a file in its way, another
            // copy of the app holding it): the setting goes back, nothing was
            // deleted, and the engine starts again where it was.
            let _ = self.inner.save_scratch(before);
            self.inner.look_and_go_on().await;
            return Err("unusable".to_owned());
        }
        // Only once the engine works in the new place is the old one cleared.
        if self.inner.is_running() {
            let old = scratch_root(&self.inner.data_dir, before.as_deref());
            clear_old_scratch(&old, before.is_some(), &root);
        }
        Ok(())
    }

    /// Before the installer of an update is launched: the job in hand is
    /// cancelled and the engine stopped, as `quit` does it (within the same
    /// bound), so that no tool is left running. Answers whether an engine
    /// was stopped, which `go_on_after_update` starts again when the install
    /// fails. An engine the server answered `update_required` is left as it
    /// is: its job has ended and no tool runs, and one started again after a
    /// failed install would check in by itself, which it never does after
    /// `update_required` (`check_in_again` still reaches it).
    pub async fn stop_for_update(&self) -> bool {
        // Asked under the guard, as `quit` asks: no clone of the handle.
        match self.inner.running().as_ref() {
            Some(running)
                if running.handle.status().borrow().connection == Connection::UpdateRequired =>
            {
                return false;
            }
            Some(running) => running.handle.ask_to_stop(),
            None => return false,
        }
        let ordinary = async {
            let _turn = self.inner.lifecycle.lock().await;
            let last = self.inner.running().as_ref().map(|r| r.handle.status());
            self.inner.stop_engine().await;
            // Work stays shown while the update downloads, with the job
            // ended: the stopped engine's last status, published under the
            // guard, as every view of the engine is.
            if let Some(last) = last {
                let last = last.borrow().clone();
                let _running = self.inner.running();
                self.inner.publish(|view| {
                    if view.status.is_some() {
                        view.status = Some(last);
                    }
                });
            }
        };
        let _ = tokio::time::timeout(QUIT_LIMIT, ordinary).await;
        true
    }

    /// The install of an update failed after `stop_for_update` stopped the
    /// engine: it starts again through the gate's usual path.
    pub async fn go_on_after_update(&self) {
        let _turn = self.inner.lifecycle.lock().await;
        if !self.inner.is_running() {
            self.inner.look_and_go_on().await;
        }
    }

    /// Tries the scratch folder kept again (its drive was plugged back in),
    /// and starts the engine when it can be used. The error is the word
    /// `unusable`: it still cannot be used.
    pub async fn retry_scratch(&self) -> Result<(), String> {
        let _turn = self.inner.lifecycle.lock().await;
        if !self.inner.is_running() {
            self.inner.look_and_go_on().await;
        }
        if self.inner.view.borrow().scratch.unusable {
            return Err("unusable".to_owned());
        }
        Ok(())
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
        settings::update(&self.inner.data_dir, |kept| kept.force_software = on)
            .map_err(|_| "settings".to_owned())?;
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
        settings::update(&self.inner.data_dir, |kept| kept.limits = limits)
            .map_err(|_| "settings".to_owned())?;
        if let Some(running) = running.as_ref() {
            running.handle.set_limits(limits);
        }
        Ok(())
    }

    /// Looks for the drives the server wants and this app has not found, at
    /// once ("search again"). Nothing while no engine runs.
    pub fn search_drives(&self) {
        if let Some(running) = self.inner.running().as_ref() {
            running.handle.search_drives();
        }
    }

    /// Keeps `folder`, chosen in the system's picker, as the drive of the
    /// store `location`, when its marker names that store, and gives it to
    /// the engine. The error is a word: `other` (its marker is missing or
    /// names another store), `folder` (not a whole path) or `settings` (it
    /// was not saved); in each case nothing changed. The marker is read
    /// before any lock is taken: the folder may be on a share that is slow
    /// to answer.
    pub fn set_drive_folder(&self, location: Uuid, folder: String) -> Result<(), String> {
        let folder = self::folder(Some(folder))?.ok_or_else(|| "folder".to_owned())?;
        let kept = drives::choose(&self.inner.data_dir, location, &folder).map_err(|e| {
            match e {
                ChooseError::NotThatStore => "other",
                ChooseError::Settings(_) => "settings",
            }
            .to_owned()
        })?;
        if let Some(running) = self.inner.running().as_ref() {
            running.handle.drive_chosen(location, kept);
        }
        Ok(())
    }

    /// After the server answered `update_required`, checks in once more:
    /// `working` when the server took it (the work goes on and the view says
    /// so), `update_required` when it still refuses, `unreachable` when it
    /// cannot be reached or no engine runs, `unauthorized` when the key is
    /// refused (the view then goes to Connect), `tools_missing` or
    /// `scratch_missing` when the tools or the scratch folder are gone
    /// (nothing was sent). It holds `lifecycle` while
    /// its check-in is out, as `clear_cache` does, so no stop of the engine
    /// (a disconnect, tools gone, a key refused) overlaps it: a stop waits for
    /// its answer and then owns the handle alone. A quit does not wait: it
    /// asks the loop to stop first, which ends the check-in.
    pub async fn check_in_again(&self) -> String {
        let _turn = self.inner.lifecycle.lock().await;
        let handle = self.inner.running().as_ref().map(|r| r.handle.clone());
        let checked = match handle {
            Some(handle) => handle.check_in_again().await,
            None => CheckedAgain::Unreachable,
        };
        match checked {
            CheckedAgain::Working => "working",
            CheckedAgain::UpdateRequired => "update_required",
            CheckedAgain::Unreachable => "unreachable",
            CheckedAgain::Unauthorized => "unauthorized",
            CheckedAgain::ToolsMissing => "tools_missing",
            CheckedAgain::ScratchMissing => "scratch_missing",
        }
        .to_owned()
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

    pub fn busy(&self) -> bool {
        self.inner
            .view
            .borrow()
            .status
            .as_ref()
            .is_some_and(|s| s.job.is_some())
    }

    /// Stops the engine: the job in hand is cancelled and reports nothing. A
    /// download or a probe of the tools under way ends at once.
    ///
    /// Everything is cancelled before anything is waited for: the download
    /// and the probe (`closing`), and the engine, whose loop then ends and
    /// answers a `stop_if_idle` that a holder of `lifecycle` waits on. In the
    /// ordinary case that holder lets go at once, and the engine is stopped
    /// and awaited, and a download's part folder removed, well within the
    /// bound.
    pub async fn quit(&self) {
        self.inner.closing.cancel();
        if let Some(running) = self.inner.running().as_ref() {
            running.handle.ask_to_stop();
        }
        let ordinary = async {
            let _turn = self.inner.lifecycle.lock().await;
            self.inner.stop_engine().await;
        };
        // The last resort, never the ordinary way out: a wait that would not
        // end (a bug yet to be found) must not trap the window. After
        // `QUIT_LIMIT` the quit returns and the app ends: the system frees
        // the engine's lock as the process goes, and the tools' part folder
        // is left to the next fetch, which removes it before it downloads.
        let _ = tokio::time::timeout(QUIT_LIMIT, ordinary).await;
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

#[derive(Debug)]
enum NotStarted {
    /// The scratch folder chosen cannot be made or written to.
    Scratch,
    /// The engine refused to start (its data folder cannot be used, or is in use).
    Engine,
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

impl Inner {
    fn running(&self) -> std::sync::MutexGuard<'_, Option<Running>> {
        lock(&self.running)
    }

    fn ready(&self) -> std::sync::MutexGuard<'_, Option<Tools>> {
        lock(&self.ready)
    }

    fn fetching(&self) -> std::sync::MutexGuard<'_, Option<Fetching>> {
        lock(&self.fetching)
    }

    fn probing(&self) -> std::sync::MutexGuard<'_, CancellationToken> {
        lock(&self.probing)
    }

    fn is_running(&self) -> bool {
        self.running().is_some()
    }

    fn job_in_hand(&self) -> bool {
        self.running()
            .as_ref()
            .is_some_and(|r| r.handle.status().borrow().job.is_some())
    }

    /// Publishes a change of the view, when it changes something.
    fn publish(&self, change: impl FnOnce(&mut View)) {
        self.view.send_if_modified(|shown| {
            let before = shown.clone();
            change(shown);
            *shown != before
        });
    }

    fn show_connect(&self, notice: Option<&str>) {
        self.publish(|view| {
            view.screen = Screen::Connect;
            view.status = None;
            view.notice = notice.map(str::to_owned);
            view.scratch.unusable = false;
        });
    }

    /// The scratch folder kept cannot be used: no engine runs, and the page
    /// shows so in place of Work (never Connect: the key is kept).
    fn show_unusable(&self) {
        self.publish(|view| {
            view.screen = Screen::Work;
            view.status = None;
            view.notice = None;
            view.scratch.unusable = true;
        });
    }

    fn show_work(&self, status: Status, gone: Option<ToolsState>) {
        self.publish(|view| {
            view.screen = Screen::Work;
            view.status = Some(status);
            view.notice = None;
            view.scratch.unusable = false;
            if let Some(gone) = gone {
                view.tools.state = gone;
            }
        });
    }

    fn set_state(&self, state: ToolsState) {
        self.publish(|view| view.tools.state = state);
    }

    fn own(&self) -> Own {
        let kept = settings::load(&self.data_dir);
        Own {
            ffmpeg_dir: kept.ffmpeg_dir,
            vips_dir: kept.vips_dir,
        }
    }

    /// The bytes of the pins a download would fetch: those whose tool is not
    /// a folder of one's own.
    fn bytes_wanted(&self, own: &Own) -> u64 {
        let ToolSource::Toolbox(toolbox) = &self.source else {
            return 0;
        };
        toolbox::wanted(&toolbox.pins(), own)
            .iter()
            .map(|pin| pin.size)
            .fold(0, u64::saturating_add)
    }

    /// What the gate shows for `missing`. A file of the download that is not
    /// there has no reason: the download is asked for; but right after a
    /// download that went well it was removed (`removed`, with its name). A
    /// file of a folder of one's own is named by its name alone; the folder
    /// is shown as given.
    fn missing(&self, missing: &Missing, own: &Own, looked: Looked) -> ToolsState {
        let (reason, name) = match missing {
            Missing::File(path) => {
                let mine = [&own.ffmpeg_dir, &own.vips_dir]
                    .into_iter()
                    .flatten()
                    .any(|dir| path.parent() == Some(dir.as_path()));
                let name = path
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned());
                match (name, mine, looked) {
                    (Some(name), true, _) => (Some("file"), Some(name)),
                    (Some(name), false, Looked::Fetched) => (Some("removed"), Some(name)),
                    _ => (None, None),
                }
            }
            Missing::DoesNotRun { tool, .. } => (Some("tool"), Some(tool.clone())),
            Missing::Encoder(encoder) => (Some("encoder"), Some(encoder.clone())),
        };
        ToolsState::Missing {
            reason,
            name,
            bytes: self.bytes_wanted(own),
        }
    }

    /// What the gate shows while the engine says its tools are missing.
    fn gone(&self) -> ToolsState {
        let own = self.own();
        let found = match (&self.source, self.ready().clone()) {
            (ToolSource::Toolbox(toolbox), Some(tools)) => toolbox.present(&tools),
            _ => Ok(()),
        };
        match found {
            Err(missing) => self.missing(&missing, &own, Looked::Again),
            Ok(()) => ToolsState::Missing {
                reason: None,
                name: None,
                bytes: self.bytes_wanted(&own),
            },
        }
    }

    /// Under `lifecycle`, with no engine running: where the tools are, and
    /// whether they pass (`present`, then the probe). Answers the tools that
    /// pass; the view says what the gate found. A probe cancelled here (by a
    /// change of folders or a quit) answers nothing and changes nothing.
    async fn look(&self) -> Option<Tools> {
        self.look_after(Looked::Again).await
    }

    /// `look`, saying what came before it.
    async fn look_after(&self, looked: Looked) -> Option<Tools> {
        let toolbox = match &self.source {
            ToolSource::Fixed(tools) => {
                *self.ready() = Some(tools.clone());
                self.set_state(ToolsState::Ready);
                return Some(tools.clone());
            }
            ToolSource::Toolbox(toolbox) => toolbox.clone(),
        };
        let own = self.own();
        let tools = toolbox.locate(&self.data_dir, &own);
        let cancel = self.closing.child_token();
        *self.probing() = cancel.clone();
        let probed = match toolbox.present(&tools) {
            Ok(()) => toolbox.probe(&tools, &cancel).await,
            Err(missing) => Err(missing),
        };
        if cancel.is_cancelled() {
            return None;
        }
        match probed {
            Ok(()) => {
                *self.ready() = Some(tools.clone());
                self.set_state(ToolsState::Ready);
                // Whatever failed before, these pass. The fallback after a
                // failed download says so again once it has looked.
                self.publish(|view| view.tools.download_failed = false);
                Some(tools)
            }
            Err(missing) => {
                *self.ready() = None;
                let state = self.missing(&missing, &own, looked);
                // The gate takes over: the scratch folder is not what fails.
                self.publish(|view| {
                    view.tools.state = state;
                    view.scratch.unusable = false;
                });
                None
            }
        }
    }

    /// Under `lifecycle`, no engine running: looks, and goes on when the
    /// tools pass.
    async fn look_and_go_on(self: &Arc<Self>) {
        if let Some(tools) = self.look().await {
            self.go_on(tools);
        }
    }

    /// Under `lifecycle`, the gate passed with `tools`, no engine running:
    /// the engine is started with the key kept, or Connect is shown.
    fn go_on(self: &Arc<Self>, tools: Tools) {
        match self.store.load() {
            Ok(Some(credentials)) => match self.start_engine(credentials, tools) {
                Ok(()) => {}
                Err(NotStarted::Scratch) => self.show_unusable(),
                Err(NotStarted::Engine) => self.show_connect(Some("data_dir")),
            },
            // A key refused while the tools were changed was forgotten then:
            // Connect still says why.
            Ok(None) => {
                let refused = self.view.borrow().notice.as_deref() == Some(UNAUTHORIZED);
                self.show_connect(refused.then_some(UNAUTHORIZED));
            }
            // The entry is there but cannot be read: a new code replaces it.
            Err(_) => self.show_connect(Some("unreadable")),
        }
    }

    /// Under `lifecycle`: stops the engine, if one runs, for the gate to look
    /// again; the gate says "checking" meanwhile. Only an engine with no job
    /// is stopped: a check-in that is out is waited for, and when it brings
    /// a job the engine goes on, nothing is cancelled, and this answers
    /// `false`. When that check-in (or an earlier one) was refused the key,
    /// the key is forgotten and Connect says so, as `unauthorized` does.
    async fn leave_work(&self) -> bool {
        let Some(handle) = self.running().as_ref().map(|r| r.handle.clone()) else {
            return true;
        };
        let idle = handle.stop_if_idle().await;
        let refused = handle.status().borrow().connection == Connection::Unauthorized;
        drop(handle);
        if !idle {
            return false;
        }
        self.stop_engine().await;
        if refused {
            let _ = self.store.clear();
        }
        self.publish(|view| {
            view.screen = Screen::Connect;
            view.status = None;
            view.notice = refused.then(|| UNAUTHORIZED.to_owned());
            view.tools.state = ToolsState::Checking;
            view.scratch.unusable = false;
        });
        true
    }

    /// Under `lifecycle`, no engine running: downloads the tools, holding the
    /// data folder's lock, with the progress in the view (at each whole
    /// percent). The first total shown is the fetch's own: the pins wanted.
    async fn fetch(
        &self,
        toolbox: &dyn Toolbox,
        own: &Own,
        fresh: bool,
        cancel: &CancellationToken,
    ) -> Result<(), Failure> {
        let total = self.bytes_wanted(own);
        self.set_state(ToolsState::Downloading { done: 0, total });
        // The lock the engine takes as it starts: no engine and no other copy
        // of the app uses the folder while the files are written.
        let _lock = match lock_data_dir(&self.data_dir) {
            Ok(lock) => lock,
            Err(StartError::InUse) => return Err(Failure::Busy),
            // The data folder's lock is never the scratch folder's.
            Err(_) => {
                return Err(Failure::Fetch(FetchError::Unpack(
                    "the data folder cannot be used".into(),
                )));
            }
        };
        let percent = AtomicU64::new(0);
        let progress = |done: u64, total: u64| {
            let now = done.saturating_mul(100).checked_div(total).unwrap_or(100);
            if percent.swap(now, Ordering::Relaxed) != now {
                self.set_state(ToolsState::Downloading { done, total });
            }
        };
        toolbox
            .fetch(
                &self.data_dir,
                own,
                fresh,
                self.host.as_ref(),
                &self.version,
                &progress,
                cancel,
            )
            .await
            .map_err(Failure::Fetch)
    }

    /// Starts, once, the task that looks again every few seconds at folders
    /// of one's own that did not pass.
    fn watch_folders(self: &Arc<Self>) {
        let ToolSource::Toolbox(toolbox) = &self.source else {
            return;
        };
        if self.watching.swap(true, Ordering::SeqCst) {
            return;
        }
        let every = toolbox.look_every();
        let inner = Arc::downgrade(self);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(every).await;
                let Some(app) = inner.upgrade() else {
                    return;
                };
                if app.closing.is_cancelled() {
                    return;
                }
                if !app.folders_due() {
                    continue;
                }
                let _turn = app.lifecycle.lock().await;
                if app.folders_due()
                    && !app.is_running()
                    && let Some(tools) = app.look().await
                {
                    app.go_on(tools);
                }
            }
        });
    }

    fn folders_due(&self) -> bool {
        let view = self.view.borrow();
        matches!(view.tools.state, ToolsState::Missing { .. })
            && (view.tools.ffmpeg_dir.is_some() || view.tools.vips_dir.is_some())
    }

    /// Under `lifecycle`, with no engine running. A scratch folder chosen is
    /// made and proved writable first; with none, the data folder is the
    /// engine's to make, as before.
    fn start_engine(
        self: &Arc<Self>,
        credentials: Credentials,
        tools: Tools,
    ) -> Result<(), NotStarted> {
        let kept = settings::load(&self.data_dir);
        let scratch_dir = scratch_root(&self.data_dir, kept.scratch_dir.as_deref());
        let chosen = kept.scratch_dir.is_some();
        if chosen && prove_writable(&scratch_dir).is_err() {
            return Err(NotStarted::Scratch);
        }
        let tools_present = match &self.source {
            ToolSource::Fixed(_) => ToolsPresent::always(),
            ToolSource::Toolbox(toolbox) => {
                let (toolbox, tools) = (toolbox.clone(), tools.clone());
                ToolsPresent::new(move || toolbox.present(&tools).is_ok())
            }
        };
        let handle = Engine::start_with(
            Config {
                credentials,
                app_version: self.version.clone(),
                data_dir: self.data_dir.clone(),
                scratch_dir,
                tools,
                check_in_every: CHECK_IN_EVERY,
                tools_present,
            },
            self.host.clone(),
            Tuning {
                gpu: self.gpu_search.clone(),
                ..Tuning::default()
            },
        )
        .map_err(|error| match error {
            // What the engine found in the scratch folder chosen.
            StartError::ScratchUnusable(_) | StartError::ScratchInUse if chosen => {
                NotStarted::Scratch
            }
            _ => NotStarted::Engine,
        })?;
        let run = self.runs.fetch_add(1, Ordering::SeqCst) + 1;
        let status = handle.status();
        let mut running = self.running();
        self.show_work(status.borrow().clone(), None);
        let forward = tokio::spawn(forward(Arc::downgrade(self), run, status));
        *running = Some(Running {
            run,
            handle: Arc::new(handle),
            forward,
        });
        Ok(())
    }

    /// Keeps `chosen` as the scratch folder and shows it; answers the one
    /// kept before. Held under `running`, as the other settings are saved.
    fn save_scratch(&self, chosen: Option<PathBuf>) -> std::io::Result<Option<PathBuf>> {
        let saved = {
            let _running = self.running();
            let mut before = None;
            settings::update(&self.data_dir, |kept| {
                before = std::mem::replace(&mut kept.scratch_dir, chosen);
            })
            .map(|kept| (before, kept))
        };
        let (before, kept) = saved?;
        self.publish(|view| {
            view.scratch = scratch_view(&self.data_dir, &kept.scratch_dir);
        });
        Ok(before)
    }

    /// The scratch folder of the engine `run` went away and it has no job
    /// in hand: it is stopped, and the gate's usual path shows the scratch
    /// screen (or starts it again, when the folder is back meanwhile).
    fn scratch_gone(self: Arc<Self>, run: u64) -> BoxFuture<'static, ()> {
        Box::pin(async move {
            let _turn = self.lifecycle.lock().await;
            if self.running().as_ref().map(|r| r.run) != Some(run) {
                return;
            }
            if !self.leave_work().await {
                // A job came after all: its statuses are forwarded again.
                let mut running = self.running();
                if let Some(r) = running.as_mut().filter(|r| r.run == run) {
                    let status = r.handle.status();
                    r.forward = tokio::spawn(forward(Arc::downgrade(&self), run, status));
                }
                return;
            }
            self.look_and_go_on().await;
        })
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
        self.show_connect(Some(UNAUTHORIZED));
    }

    /// The tools of the engine `run` are gone and it has no job in hand: it
    /// is stopped and the gate looks again.
    ///
    /// Boxed, so that its type is named: `forward` spawns it, and it may
    /// spawn `forward` again.
    fn tools_gone(self: Arc<Self>, run: u64) -> BoxFuture<'static, ()> {
        Box::pin(async move {
            let _turn = self.lifecycle.lock().await;
            if self.running().as_ref().map(|r| r.run) != Some(run) {
                return;
            }
            if !self.leave_work().await {
                // A job came after all: the engine goes on, and its statuses
                // are forwarded again; the tools are looked at once it ends.
                let mut running = self.running();
                if let Some(r) = running.as_mut().filter(|r| r.run == run) {
                    let status = r.handle.status();
                    r.forward = tokio::spawn(forward(Arc::downgrade(&self), run, status));
                }
                return;
            }
            if let Some(tools) = self.look().await {
                self.go_on(tools);
            }
        })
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
/// engine that runs, and turns an `unauthorized` into Connect. Tools that are
/// gone are looked at once when the engine says so, not at each status.
async fn forward(inner: std::sync::Weak<Inner>, run: u64, mut status: watch::Receiver<Status>) {
    let mut missing = false;
    loop {
        let current = status.borrow_and_update().clone();
        let Some(app) = inner.upgrade() else {
            return;
        };
        if current.connection == Connection::Unauthorized {
            app.unauthorized(run).await;
            return;
        }
        // The tools are gone: the Tools screen is shown, and the engine is
        // stopped once the job in hand has ended as it would have. On a
        // task of its own, since stopping the engine ends this one.
        if current.tools_missing && current.job.is_none() {
            tokio::spawn(app.clone().tools_gone(run));
            return;
        }
        // The scratch folder went away: the scratch screen, the same way.
        if current.scratch_missing && current.job.is_none() {
            tokio::spawn(app.clone().scratch_gone(run));
            return;
        }
        {
            let running = app.running();
            if running.as_ref().map(|r| r.run) != Some(run) {
                return;
            }
            let turned = match (missing, current.tools_missing) {
                (false, true) => Some(app.gone()),
                (true, false) => Some(ToolsState::Ready),
                _ => None,
            };
            missing = current.tools_missing;
            app.show_work(current, turned);
        }
        drop(app);
        if status.changed().await.is_err() {
            return;
        }
    }
}
