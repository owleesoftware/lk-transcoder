//! The loop: a check-in with the server every few seconds, the job it hands
//! out run on a task of its own, and one status for the screens.
//!
//! One task owns the state. The job reports back through its join handle, the
//! screens' calls arrive as commands, and the status is published only from
//! the loop.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use serde::Serialize;
use time::OffsetDateTime;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinHandle;
use tokio::time::{Instant, MissedTickBehavior, interval, interval_at, sleep_until};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::api::{ApiError, CheckIn, CheckInAnswer, Client, Credentials, Job, JobInHand, Kind};
use crate::cache::Cache;
use crate::drives::{Finder, Reads, Searched};
use crate::host::Host;
use crate::job::{
    Encoders, JobContext, LOST_JOB, Outcome, Progress, SERVER_WAIT_CAP, Stage, Waits, report_lost,
    run_job_with,
};
use crate::settings::{self, JobLimits, Limits};
use crate::stats::{self, Stats};
use crate::tools::Tools;
use crate::video::{Encoder, GpuFound, Skipped, TRIAL_LIMIT, find_gpu};

/// How often the cache is swept after the sweep at start.
const SWEEP_EVERY: Duration = Duration::from_secs(60 * 60);
/// How often the job's progress is copied into the status while one is in hand.
const PROGRESS_EVERY: Duration = Duration::from_millis(200);
/// How many finished jobs the status keeps.
const RECENT: usize = 20;
/// How often the drives still missing are looked for again.
const SEARCH_EVERY: Duration = Duration::from_secs(10 * 60);

/// The time of `Finished::at` and of the sweeps: the one place the clock is read.
fn now() -> SystemTime {
    SystemTime::now()
}

#[derive(Debug, Clone)]
pub struct Config {
    pub credentials: Credentials,
    pub app_version: String,
    /// Holds the lock, `settings.json` and the GPU trial's files.
    pub data_dir: PathBuf,
    /// The scratch root, already resolved by the caller: holds `originals/`
    /// and `work/`. The data folder itself, or a folder of the app's own in
    /// the one the person chose.
    pub scratch_dir: PathBuf,
    pub tools: Tools,
    /// 5 seconds outside tests.
    pub check_in_every: Duration,
    /// Asked before each check-in.
    pub tools_present: ToolsPresent,
}

/// Whether the tools are all there, which the app answers (from
/// `toolbox::present`, a look at the files that runs no tool). It is asked
/// before each check-in: while it says no, no check-in is made and it is
/// asked again after `check_in_every`.
#[derive(Clone)]
pub struct ToolsPresent(Arc<dyn Fn() -> bool + Send + Sync>);

impl ToolsPresent {
    pub fn new(present: impl Fn() -> bool + Send + Sync + 'static) -> ToolsPresent {
        ToolsPresent(Arc::new(present))
    }

    /// Always yes: tools the app does not watch (the tests' own).
    pub fn always() -> ToolsPresent {
        ToolsPresent::new(|| true)
    }

    fn ask(&self) -> bool {
        (self.0)()
    }
}

impl Default for ToolsPresent {
    fn default() -> ToolsPresent {
        ToolsPresent::always()
    }
}

impl std::fmt::Debug for ToolsPresent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ToolsPresent")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Connection {
    Connecting,
    Online,
    Unreachable,
    Unauthorized,
    /// The server answered the check-in `update_required`: this version is
    /// below its minimum. The work ends until the app starts again.
    #[serde(rename = "update_required")]
    UpdateRequired,
}

/// What the screens draw. It holds no secret: the server's host, not its
/// address, and never the key.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    /// The transcoder's name, once a check-in answered.
    pub name: Option<String>,
    /// The host of the server's address.
    pub server: String,
    /// The username the key was made for.
    pub account: String,
    pub connection: Connection,
    pub paused: bool,
    pub job: Option<JobStatus>,
    /// Newest first, at most 20.
    pub recent: Vec<Finished>,
    pub cache_bytes: u64,
    /// The bytes free on the volume of the scratch root; none when the
    /// system cannot be asked.
    pub scratch_free_bytes: Option<u64>,
    /// The GPU encoder found at start (`NVENC`, `QSV`, `AMF`), whatever the
    /// switch says; none while it is looked for, or when none works.
    pub gpu: Option<String>,
    /// The GPU is still looked for (before the first check-in): `gpu` says
    /// nothing yet.
    pub looking_for_gpu: bool,
    /// The GPU failed as many encodes in a row as `limits.gpu_failures`
    /// allows, each made again in software: videos are encoded in software
    /// until the app is started again. `gpu` still names what was found.
    pub gpu_given_up: bool,
    /// Each kind of GPU encoder tried before the one found (or all three,
    /// when none works) and why it is not used, in the order tried; empty
    /// while the search runs. The switch changes nothing of it.
    pub gpu_skipped: Vec<Skipped>,
    /// The switch "Always encode in software", as kept in `settings.json`.
    pub force_software: bool,
    /// The limits of this device, as kept in `settings.json`; a value that
    /// is absent is no limit.
    pub limits: Limits,
    /// The tools were not all there before the last check-in due, which was
    /// not made: no work is asked for until they are back.
    pub tools_missing: bool,
    /// The scratch root (other than the data folder) did not hold its
    /// `originals/` and `work/` folders before the last check-in due with no
    /// job in hand, which was not made: no job is taken until they are back.
    pub scratch_missing: bool,
    /// What this PC has processed: the jobs done of each kind, with the
    /// bytes of their originals and of their variants, kept in the data
    /// folder's `stats.json`.
    pub stats: Stats,
    /// The drives the server wants found, in the order of its last answer.
    pub drives: Vec<DriveStatus>,
    /// The drives missing are being looked for.
    pub searching_drives: bool,
}

/// A drive the server wants found, and where this app found it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DriveStatus {
    pub location_id: Uuid,
    pub name: String,
    /// The folder, when its marker was read at the last look; none while it
    /// is missing.
    pub path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JobStatus {
    pub id: Uuid,
    pub file: String,
    pub recipe: String,
    pub stage: Stage,
    pub percent: u8,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Finished {
    pub file: String,
    pub recipe: String,
    /// "done", "failed" or "cancelled".
    pub result: String,
    pub reason: Option<String>,
    pub detail: Option<String>,
    /// What made a video that is done: `NVENC`, `QSV`, `AMF` or `software`;
    /// absent for an image, and for a job that did not end done.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub encoder: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub at: OffsetDateTime,
}

#[doc(hidden)]
pub type CheckInFuture<'a> =
    Pin<Box<dyn Future<Output = Result<CheckInAnswer, ApiError>> + Send + 'a>>;

/// The check-in call, which a test replaces to drive the loop on a paused clock.
#[doc(hidden)]
pub trait CheckInCall: Send + Sync {
    fn check_in<'a>(&'a self, body: &'a CheckIn) -> CheckInFuture<'a>;
}

impl CheckInCall for Client {
    fn check_in<'a>(&'a self, body: &'a CheckIn) -> CheckInFuture<'a> {
        Box::pin(Client::check_in(self, body))
    }
}

#[doc(hidden)]
pub type JobFuture<'a> = Pin<Box<dyn Future<Output = Outcome> + Send + 'a>>;

/// The run of one job, which a test replaces to end a job as it likes (or to
/// make it panic) without a server.
#[doc(hidden)]
pub trait JobCall: Send + Sync {
    fn run<'a>(
        &'a self,
        ctx: &'a JobContext,
        job: &'a Job,
        progress: &'a Progress,
        cancel: &'a CancellationToken,
        waits: &'a Waits,
    ) -> JobFuture<'a>;
}

struct RunJob;

impl JobCall for RunJob {
    fn run<'a>(
        &'a self,
        ctx: &'a JobContext,
        job: &'a Job,
        progress: &'a Progress,
        cancel: &'a CancellationToken,
        waits: &'a Waits,
    ) -> JobFuture<'a> {
        Box::pin(run_job_with(ctx, job, progress, cancel, waits))
    }
}

/// What tests change: the waits of the job and of the loop, the check-in,
/// the run of a job and the search for a GPU.
#[doc(hidden)]
#[derive(Default)]
pub struct Tuning {
    /// `server_unit` is also the loop's first wait after a check-in the server
    /// did not answer.
    pub waits: Waits,
    /// `None`: the server's, through a `Client`.
    pub check_in: Option<Arc<dyn CheckInCall>>,
    /// `None`: `run_job_with`.
    pub job: Option<Arc<dyn JobCall>>,
    pub gpu: GpuSearch,
}

/// How the engine looks for a GPU encoder at its start. Tests that are not
/// about the GPU skip the trials, which take seconds where the encoders are
/// compiled in.
#[doc(hidden)]
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum GpuSearch {
    /// The trials of `find_gpu`: the app's.
    #[default]
    Trials,
    /// No trial: this is what is found, with no kind skipped.
    Found(Option<Encoder>),
    /// No trial: this is what the search answers.
    Answered(GpuFound),
    /// A search that never ends, for the tests of a stop during it.
    Never,
}

impl GpuSearch {
    async fn run(self, tools: Tools, data_dir: PathBuf, cancel: CancellationToken) -> GpuFound {
        match self {
            GpuSearch::Trials => find_gpu(&tools, &data_dir, &cancel, TRIAL_LIMIT).await,
            GpuSearch::Found(encoder) => GpuFound {
                encoder,
                skipped: Vec::new(),
            },
            GpuSearch::Answered(found) => found,
            GpuSearch::Never => std::future::pending().await,
        }
    }
}

/// Why the engine cannot start. It carries the system's reason, never a path.
#[derive(Debug, thiserror::Error)]
pub enum StartError {
    /// The data directory cannot hold its lock, or (when it is the scratch
    /// root) `originals/`, or `work/` cannot be emptied (a read-only or full
    /// disk, wrong permissions, a file in the way).
    #[error("The app's data directory cannot be used: {0}")]
    Unusable(std::io::Error),
    /// Another engine, in this process or another, holds the directory's lock.
    #[error("Another copy of the app is already using this data folder.")]
    InUse,
    /// A scratch root other than the data folder cannot hold its lock or
    /// `originals/`, `work/` cannot be emptied, or it cannot be written to.
    #[error("The scratch folder cannot be used: {0}")]
    ScratchUnusable(std::io::Error),
    /// Another engine (another copy of the app, with another data folder)
    /// holds the scratch root's lock.
    #[error("Another copy of the app is already using this scratch folder.")]
    ScratchInUse,
}

const LOCK_FILE: &str = "lock";

/// How long a lock held by another is tried again before the start is refused.
const LOCK_PATIENCE: Duration = Duration::from_secs(1);

/// Takes the data directory's lock: an exclusive lock of the system on
/// `<data_dir>/lock`, held while the returned file is open. The system frees
/// it when the file is closed, the engine's loop ended, or the process dies.
///
/// A lock just let go of may still be held for a moment: on a Mac (and on
/// Unix in general) a child process that this process is starting right then
/// holds a copy of its open files until the child's program runs. So a lock
/// that is taken is tried again for up to a second.
///
/// The engine takes it as it starts; the app takes it itself for the fetch of
/// the tools (`toolbox::fetch`), which runs while no engine does.
pub fn lock_data_dir(data_dir: &Path) -> Result<std::fs::File, StartError> {
    take_lock(data_dir).map_err(|locked| match locked {
        Locked::InUse => StartError::InUse,
        Locked::Failed(e) => StartError::Unusable(e),
    })
}

/// Why a lock of a folder was not taken.
enum Locked {
    InUse,
    Failed(std::io::Error),
}

/// The lock of `<dir>/lock`, as `lock_data_dir` takes it: the data
/// folder's, and a scratch root's other than the data folder.
fn take_lock(dir: &Path) -> Result<std::fs::File, Locked> {
    std::fs::create_dir_all(dir).map_err(Locked::Failed)?;
    let file = std::fs::File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join(LOCK_FILE))
        .map_err(Locked::Failed)?;
    let started = std::time::Instant::now();
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(std::fs::TryLockError::WouldBlock) if started.elapsed() < LOCK_PATIENCE => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(std::fs::TryLockError::WouldBlock) => return Err(Locked::InUse),
            Err(std::fs::TryLockError::Error(e)) => return Err(Locked::Failed(e)),
        }
    }
}

const WRITE_PROOF: &str = ".write-proof";

/// Makes `root` (and what leads to it) and proves it can be written to, by
/// making and removing a small file. When that fails, the folders it made
/// itself are removed again (only those, and only when empty).
pub fn prove_writable(root: &Path) -> std::io::Result<()> {
    prove_with(
        root,
        // Stays the old name on purpose: the proof's bytes are data, not a name shown.
        |file| std::fs::write(file, b"lightkeeper transcoder"),
        |dir| {
            let _ = std::fs::remove_dir(dir);
        },
    )
}

/// `prove_writable`, with the write of the proof and the removal of a
/// folder given (tests refuse the one and record the other).
fn prove_with(
    root: &Path,
    write: impl Fn(&Path) -> std::io::Result<()>,
    remove: impl Fn(&Path),
) -> std::io::Result<()> {
    // Only the folders this very call creates, as it creates them: a link
    // or a junction already there (its target unplugged, say) is never one.
    let mut made = Vec::new();
    let proved = (|| {
        make_dirs(root, &mut made)?;
        let proof = root.join(WRITE_PROOF);
        write(&proof)?;
        std::fs::remove_file(&proof)
    })();
    if proved.is_err() {
        // The deepest first.
        for dir in made.iter().rev() {
            remove(dir);
        }
    }
    proved
}

/// Makes `dir` and the folders that lead to it, one `create_dir` at a time,
/// and records each it made, the outermost first.
fn make_dirs(dir: &Path, made: &mut Vec<PathBuf>) -> std::io::Result<()> {
    if dir.is_dir() {
        return Ok(());
    }
    if let Some(parent) = dir.parent()
        && !parent.as_os_str().is_empty()
    {
        make_dirs(parent, made)?;
    }
    match std::fs::create_dir(dir) {
        Ok(()) => {
            made.push(dir.to_owned());
            Ok(())
        }
        // Made meanwhile by another: not this call's.
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && dir.is_dir() => Ok(()),
        Err(e) => Err(e),
    }
}

/// Whether the scratch root still holds `originals/` and `work/`, as
/// folders: a look only, nothing written, asked before each check-in with
/// no job in hand, so that a drive that went away is noticed before a job
/// is taken (a full drive is not: a job fails for space, as before).
fn scratch_there(root: &Path) -> std::io::Result<()> {
    for dir in ["originals", "work"] {
        if !std::fs::metadata(root.join(dir))?.is_dir() {
            return Err(std::io::Error::other(format!("{dir} is not a folder")));
        }
    }
    Ok(())
}

/// `scratch_there`, and `work/` can be written to: asked at the start.
fn scratch_usable(root: &Path) -> std::io::Result<()> {
    scratch_there(root)?;
    let proof = root.join("work").join(WRITE_PROOF);
    // Stays the old name on purpose: the proof's bytes are data, not a name shown.
    std::fs::write(&proof, b"lightkeeper transcoder")?;
    std::fs::remove_file(&proof)
}

pub struct Engine;

impl Engine {
    /// Starts the loop on the current Tokio runtime. Nothing is started when
    /// the data directory cannot be used.
    pub fn start(config: Config, host: Arc<dyn Host>) -> Result<Handle, StartError> {
        Engine::start_with(config, host, Tuning::default())
    }

    #[doc(hidden)]
    pub fn start_with(
        config: Config,
        host: Arc<dyn Host>,
        tuning: Tuning,
    ) -> Result<Handle, StartError> {
        // Before anything in the directory is touched: a second engine on it
        // would empty `work/` under the first and check in with the same key.
        let lock = lock_data_dir(&config.data_dir)?;
        // A scratch root elsewhere has a lock of its own, taken the same way:
        // another copy of the app, with another data folder, may have chosen
        // the same folder. What fails there is the scratch folder's.
        let elsewhere = config.scratch_dir != config.data_dir;
        let scratch_error = |e| {
            if elsewhere {
                StartError::ScratchUnusable(e)
            } else {
                StartError::Unusable(e)
            }
        };
        let scratch_lock = match elsewhere {
            true => Some(
                take_lock(&config.scratch_dir).map_err(|locked| match locked {
                    Locked::InUse => StartError::ScratchInUse,
                    Locked::Failed(e) => StartError::ScratchUnusable(e),
                })?,
            ),
            false => None,
        };
        let cache = Cache::open(&config.scratch_dir).map_err(scratch_error)?;
        let work_dir = config.scratch_dir.join("work");
        empty_dir(&work_dir).map_err(scratch_error)?;
        if elsewhere {
            scratch_usable(&config.scratch_dir).map_err(StartError::ScratchUnusable)?;
        }
        let kept = settings::load(&config.data_dir);
        let config_scratch = config.scratch_dir.clone();
        let status = Status {
            name: None,
            server: config
                .credentials
                .server
                .host_str()
                .unwrap_or_default()
                .to_owned(),
            account: config.credentials.account.clone(),
            connection: Connection::Connecting,
            paused: false,
            job: None,
            recent: Vec::new(),
            cache_bytes: cache.bytes(),
            scratch_free_bytes: host.free_space(&config.scratch_dir).ok(),
            gpu: None,
            looking_for_gpu: true,
            gpu_given_up: false,
            gpu_skipped: Vec::new(),
            force_software: kept.force_software,
            limits: kept.limits,
            tools_missing: false,
            scratch_missing: false,
            stats: stats::load(&config.data_dir),
            drives: Vec::new(),
            searching_drives: false,
        };
        let (status_tx, status_rx) = watch::channel(status);
        let (commands_tx, commands_rx) = mpsc::unbounded_channel();
        let shutdown = CancellationToken::new();
        let check_in = tuning
            .check_in
            .unwrap_or_else(|| Arc::new(Client::new(config.credentials.clone())));
        let encoders = Encoders::default();
        encoders.set_force_software(kept.force_software);
        encoders.set_gpu_failures(kept.limits.gpu_failures);
        let ctx = Arc::new(JobContext {
            client: Client::new(config.credentials),
            cache,
            tools: config.tools,
            host,
            data_dir: config.data_dir,
            scratch_dir: config_scratch.clone(),
            work_dir,
            encoders,
            limits: std::sync::Mutex::new(JobLimits::from(&kept.limits)),
        });
        let run = tuning.job.unwrap_or_else(|| Arc::new(RunJob));
        let state = Loop {
            ctx,
            check_in,
            run,
            waits: tuning.waits,
            gpu_search: tuning.gpu,
            every: config.check_in_every,
            tools_present: config.tools_present,
            finder: Finder::new(kept.drives),
            app_version: config.app_version,
            status: status_tx,
            paused: false,
            scratch_watched: elsewhere.then(|| config_scratch.clone()),
            _lock: lock,
            _scratch_lock: scratch_lock,
        };
        let task = tokio::spawn(state.run(commands_rx, shutdown.clone()));
        Ok(Handle {
            status: status_rx,
            commands: commands_tx,
            shutdown,
            task: Some(task),
        })
    }
}

enum Command {
    Paused(bool),
    ForceSoftware(bool),
    Limits(Limits),
    ClearCache(oneshot::Sender<u64>),
    /// Ends the loop if it holds no job: `true` once it has ended, `false`
    /// when a job is in hand (or a check-in out brought one), and the loop
    /// goes on.
    StopIfIdle(oneshot::Sender<bool>),
    /// One check-in now, after `update_required`; at work, nothing is sent.
    CheckInAgain(oneshot::Sender<CheckedAgain>),
    /// Look for the drives missing now ("search again").
    SearchDrives,
    /// A folder chosen in the picker, its marker checked, and kept.
    DriveChosen(Uuid, PathBuf),
}

/// What a check-in asked again (`Handle::check_in_again`) found.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckedAgain {
    /// The server took it, or the engine was at work: the work goes on.
    Working,
    /// The server still answers `update_required`.
    UpdateRequired,
    /// The server could not be reached, or the engine has stopped.
    Unreachable,
    /// The key was refused: the status says `unauthorized`.
    Unauthorized,
    /// The tools are gone: nothing was sent, and the status says
    /// `tools_missing`, as before any check-in of the work.
    ToolsMissing,
    /// The scratch folder is gone (its drive pulled out): nothing was sent,
    /// and the status says `scratch_missing`, as before any check-in of the
    /// work.
    ScratchMissing,
}

/// The screens' side of the loop. Dropped without `stop`, it still ends the
/// job in hand: the loop cancels it, which kills its tool.
pub struct Handle {
    status: watch::Receiver<Status>,
    commands: mpsc::UnboundedSender<Command>,
    shutdown: CancellationToken,
    task: Option<JoinHandle<()>>,
}

impl Handle {
    pub fn status(&self) -> watch::Receiver<Status> {
        self.status.clone()
    }

    /// Changes what the next check-in says and nothing else: a job in hand carries on.
    pub fn set_paused(&self, paused: bool) {
        let _ = self.commands.send(Command::Paused(paused));
    }

    /// Sets the switch "Always encode in software" for the jobs that start
    /// from now on; the job in hand carries on as it began. It is not saved:
    /// `settings::save` keeps it for the next start.
    pub fn set_force_software(&self, on: bool) {
        let _ = self.commands.send(Command::ForceSoftware(on));
    }

    /// Sets the limits of this device for the jobs that start from now on;
    /// the job in hand carries on with those it began with. They are not
    /// saved: `settings::save` keeps them for the next start.
    pub fn set_limits(&self, limits: Limits) {
        let _ = self.commands.send(Command::Limits(limits));
    }

    /// Removes the originals in the cache but the job in hand's; answers the bytes freed.
    pub async fn clear_cache(&self) -> u64 {
        let (reply, freed) = oneshot::channel();
        if self.commands.send(Command::ClearCache(reply)).is_err() {
            return 0;
        }
        freed.await.unwrap_or(0)
    }

    /// Ends the loop only when it holds no job, and answers whether it ended.
    /// A check-in that is out is waited for first, and none is sent
    /// meanwhile: when its answer brings a job, the job is started as usual
    /// and the loop goes on (`false`). Nothing is cancelled either way. Once
    /// this answers `true`, `stop` ends nothing but the finished loop. A
    /// check-in refused its key ends the loop too (`true`), its status left
    /// `Unauthorized`, and so does one answered `update_required`, its status
    /// left `UpdateRequired`.
    pub async fn stop_if_idle(&self) -> bool {
        let (reply, ended) = oneshot::channel();
        if self.commands.send(Command::StopIfIdle(reply)).is_err() {
            return true;
        }
        // A loop that ended without answering (stopped, or ended by a key
        // refused or by `update_required`) holds no job.
        ended.await.unwrap_or(true)
    }

    /// After `update_required`, sends one check-in: taken, the work starts
    /// again (`Working`); refused again, nothing changes. At work it sends
    /// nothing and answers `Working`.
    pub async fn check_in_again(&self) -> CheckedAgain {
        let (reply, answer) = oneshot::channel();
        if self.commands.send(Command::CheckInAgain(reply)).is_err() {
            return CheckedAgain::Unreachable;
        }
        answer.await.unwrap_or(CheckedAgain::Unreachable)
    }

    /// Looks for the drives missing at once, or once more as soon as the
    /// search under way ends. Nothing while the work is stopped.
    pub fn search_drives(&self) {
        let _ = self.commands.send(Command::SearchDrives);
    }

    /// The folder of `location`, chosen in the picker and kept
    /// (`drives::choose`): shown found, and read again and sent from the next
    /// check-in on.
    pub fn drive_chosen(&self, location: Uuid, path: PathBuf) {
        let _ = self.commands.send(Command::DriveChosen(location, path));
    }

    /// What `stop` does first, without waiting: the job in hand is cancelled
    /// and the loop ends, and a `stop_if_idle` waiting answers. A quit asks
    /// it before it waits for anything.
    pub fn ask_to_stop(&self) {
        self.shutdown.cancel();
    }

    /// Cancels the job in hand, which then reports nothing, and waits for the
    /// loop and the job to end.
    pub async fn stop(mut self) {
        self.shutdown.cancel();
        if let Some(task) = self.task.take() {
            let _ = task.await;
        }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        self.shutdown.cancel();
    }
}

/// The job in hand. Dropped, it cancels the job and aborts its task, so no
/// tool outlives the loop.
struct InHand {
    job: Job,
    progress: Arc<Progress>,
    cancel: CancellationToken,
    task: JoinHandle<Outcome>,
    /// The stage last copied into the status.
    stage: Stage,
}

impl Drop for InHand {
    fn drop(&mut self) {
        self.cancel.cancel();
        self.task.abort();
    }
}

/// A job that ended without the server learning of it (`Outcome::unreported`),
/// and how many times in a row it did.
struct Unreported {
    job: Uuid,
    ends: u32,
}

/// Aborts a task when dropped, so that a task holding it never leaves the
/// task it started running.
struct AbortOnDrop<T>(JoinHandle<T>);

impl<T> Drop for AbortOnDrop<T> {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// A check-in answered (or not), with the kept drives read again for it.
struct Answered {
    reads: Reads,
    answer: Result<CheckInAnswer, ApiError>,
}

/// A check-in sent and not yet answered, with the job it named. The kept
/// drives are read again first, on threads that may wait, so a drive that
/// does not answer never holds the loop.
struct InFlight {
    named: Option<Uuid>,
    answer: Pin<Box<dyn Future<Output = Answered> + Send>>,
}

/// The answer to the check-in out, or never when none is out.
async fn answer_of(in_flight: &mut Option<InFlight>) -> Answered {
    match in_flight {
        Some(f) => f.answer.as_mut().await,
        None => std::future::pending().await,
    }
}

/// What the search under way found, or never when none is under way.
async fn search_end(searching: &mut Option<JoinHandle<Searched>>) -> Searched {
    match searching {
        // A search that panicked found nothing.
        Some(task) => task.await.unwrap_or_default(),
        None => std::future::pending().await,
    }
}

/// The outcome of the job in hand, or never when none is in hand.
async fn job_end(in_hand: &mut Option<InHand>) -> Outcome {
    match in_hand {
        Some(h) => match (&mut h.task).await {
            Ok(outcome) => outcome,
            // The job's task catches a panic of its run and reports it; only
            // an abort of the task itself (the loop dropped) ends here.
            Err(_) => Outcome::Failed {
                reason: "encoder_error".into(),
                detail: LOST_JOB.into(),
                reported: false,
            },
        },
        None => std::future::pending().await,
    }
}

/// The wait after the `failures`-th check-in in a row the server did not
/// answer: one unit, then twice the last, up to twelve units (5, 10, 20, 40,
/// 60, 60 seconds in the app).
fn away_wait(unit: Duration, failures: u32) -> Duration {
    let doublings = failures.saturating_sub(1).min(SERVER_WAIT_CAP);
    unit.saturating_mul(1 << doublings)
        .min(unit.saturating_mul(SERVER_WAIT_CAP))
}

/// Empties `work/`: what is there was left by a run that was killed.
fn empty_dir(dir: &Path) -> std::io::Result<()> {
    match std::fs::remove_dir_all(dir) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    std::fs::create_dir_all(dir)
}

struct Loop {
    ctx: Arc<JobContext>,
    check_in: Arc<dyn CheckInCall>,
    run: Arc<dyn JobCall>,
    waits: Waits,
    gpu_search: GpuSearch,
    every: Duration,
    tools_present: ToolsPresent,
    /// The drives wanted, kept and found.
    finder: Finder,
    app_version: String,
    status: watch::Sender<Status>,
    paused: bool,
    /// The scratch root, when it is not the data folder: looked at before
    /// each check-in with no job in hand.
    scratch_watched: Option<PathBuf>,
    /// The data directory's lock, freed when the loop ends: after `stop`, or
    /// once a dropped handle's loop has ended its job.
    _lock: std::fs::File,
    /// The scratch root's own lock, when it is not the data folder.
    _scratch_lock: Option<std::fs::File>,
}

impl Loop {
    async fn run(
        mut self,
        mut commands: mpsc::UnboundedReceiver<Command>,
        shutdown: CancellationToken,
    ) {
        self.sweep(None);
        // The GPU is looked for once, before the first check-in, which then
        // names it. The screens' commands are served meanwhile, and a stop
        // (or a dropped handle) ends the trial that runs at once.
        let search = self.gpu_search.clone().run(
            self.ctx.tools.clone(),
            self.ctx.data_dir.clone(),
            shutdown.clone(),
        );
        tokio::pin!(search);
        let found = loop {
            tokio::select! {
                biased;
                () = shutdown.cancelled() => return,
                Some(command) = commands.recv() => {
                    if let Command::StopIfIdle(reply) = command {
                        let _ = reply.send(true);
                        return;
                    }
                    self.command(command, None);
                }
                found = &mut search => break found,
            }
        };
        if let Some(gpu) = found.encoder {
            self.ctx.encoders.found(gpu);
        }
        self.publish(|s| {
            s.gpu = found.encoder.and_then(|e| e.name()).map(str::to_owned);
            s.looking_for_gpu = false;
            s.gpu_skipped = found.skipped;
        });
        // A check-in asked again after `update_required` and taken: the work
        // starts again from its answer.
        let mut resumed: Option<CheckInAnswer> = None;
        loop {
            let mut in_hand: Option<InHand> = None;
            let mut in_flight: Option<InFlight> = None;
            let mut next_at = Instant::now();
            let mut failures = 0u32;
            // A job ended while a check-in was out: when the next one goes (at
            // once, or at the end of `held`).
            let mut after_end: Option<Instant> = None;
            // The last job that ended unreported, and the time before which no
            // check-in follows its next end, set when it is offered again.
            let mut unreported: Option<Unreported> = None;
            let mut held: Option<Instant> = None;
            // A stop asked for while a check-in was out: answered with its answer.
            let mut idle_stop: Option<oneshot::Sender<bool>> = None;
            let mut sweeps = interval_at(Instant::now() + SWEEP_EVERY, SWEEP_EVERY);
            sweeps.set_missed_tick_behavior(MissedTickBehavior::Delay);
            let mut refresh = interval(PROGRESS_EVERY);
            refresh.set_missed_tick_behavior(MissedTickBehavior::Delay);
            // The search for the drives missing: when the next is due, the one
            // under way, and whether one more was asked for meanwhile.
            let mut next_search: Option<Instant> = None;
            let mut searching: Option<JoinHandle<Searched>> = None;
            let mut search_again = false;
            if let Some(answer) = resumed.take() {
                next_at = Instant::now() + self.every;
                self.schedule_search(
                    &answer,
                    &mut next_search,
                    searching.is_some(),
                    &mut search_again,
                );
                self.answered(answer, None, &mut in_hand);
            }
            // The loop ends only with the connection it leaves: a key refused, or
            // a version below the server's minimum.
            let ended = loop {
                tokio::select! {
                    biased;
                    () = shutdown.cancelled() => {
                        self.end_job(&mut in_hand).await;
                        return;
                    }
                    Some(command) = commands.recv() => match command {
                        Command::StopIfIdle(reply) if in_hand.is_some() => {
                            let _ = reply.send(false);
                        }
                        Command::StopIfIdle(reply) if in_flight.is_some() => idle_stop = Some(reply),
                        Command::StopIfIdle(reply) => {
                            let _ = reply.send(true);
                            return;
                        }
                        Command::SearchDrives if searching.is_some() => search_again = true,
                        Command::SearchDrives => next_search = Some(Instant::now()),
                        command => self.command(command, in_hand.as_ref()),
                    },
                    outcome = job_end(&mut in_hand) => {
                        let ended = in_hand.take().expect("the job that ended is in hand");
                        let unauthorized = outcome == Outcome::Unauthorized;
                        unreported = outcome.unreported().then(|| Unreported {
                            job: ended.job.id,
                            ends: match &unreported {
                                Some(u) if u.job == ended.job.id => u.ends + 1,
                                _ => 1,
                            },
                        });
                        self.finished(&ended, outcome);
                        if unauthorized {
                            break Connection::Unauthorized;
                        }
                        // The next job starts without waiting, unless this one
                        // came back after ending unreported.
                        let now = Instant::now();
                        let at = match held.take() {
                            Some(until) if unreported.is_some() => until.max(now),
                            _ => now,
                        };
                        if in_flight.is_some() {
                            after_end = Some(at);
                        } else {
                            next_at = at;
                        }
                    }
                    answered = answer_of(&mut in_flight) => {
                        let named = in_flight.take().expect("the check-in answered is out").named;
                        self.read_again(answered.reads);
                        match answered.answer {
                            Ok(answer) => {
                                failures = 0;
                                self.schedule_search(&answer, &mut next_search, searching.is_some(), &mut search_again);
                                next_at = after_end.unwrap_or_else(|| Instant::now() + self.every);
                                // A job offered again after it ended unreported
                                // is started, but the check-in after its next end
                                // waits as for a server that is away, so that the
                                // server's handing it out again at once is not a
                                // loop of requests. Another job, or none, resets it.
                                if in_hand.is_none() {
                                    match (&answer.job, &unreported) {
                                        (Some(job), Some(u)) if job.id == u.job => {
                                            let wait = away_wait(self.waits.server_unit, u.ends);
                                            held = Some(Instant::now() + wait);
                                        }
                                        _ => {
                                            unreported = None;
                                            held = None;
                                        }
                                    }
                                }
                                self.answered(answer, named, &mut in_hand);
                            }
                            Err(ApiError::Unauthorized) => break Connection::Unauthorized,
                            // The server has put back the job in hand, if any:
                            // nothing is sent for it.
                            Err(e) if e.is_update_required() => break Connection::UpdateRequired,
                            // Everything else that is not an answer means the server is
                            // away: no answer or a 5xx (`Unreachable`), an answer this
                            // version cannot read (`Unreadable`), any other refusal
                            // (`Refused`), and a 404 (`Gone`), which the server never
                            // gives a check-in, so a wrong address or something in
                            // between. None of them stops the job in hand.
                            Err(
                                ApiError::Unreachable(_)
                                | ApiError::Unreadable
                                | ApiError::Refused { .. }
                                | ApiError::Gone,
                            ) => {
                                failures += 1;
                                next_at = Instant::now() + away_wait(self.waits.server_unit, failures);
                                self.publish(|s| s.connection = Connection::Unreachable);
                            }
                        }
                        after_end = None;
                        if let Some(reply) = idle_stop.take() {
                            if in_hand.is_some() {
                                let _ = reply.send(false);
                            } else {
                                let _ = reply.send(true);
                                return;
                            }
                        }
                    }
                    () = sleep_until(next_at), if in_flight.is_none() && idle_stop.is_none() => {
                        // Tools that are gone stop the asking for work; the job
                        // in hand ends as it would have. A scratch folder gone
                        // (its drive pulled out) stops it too, before a job is
                        // taken: a job in hand fails as it would have.
                        let tools = self.tools_present.ask();
                        let scratch = in_hand.is_some()
                            || self
                                .scratch_watched
                                .as_deref()
                                .is_none_or(|root| scratch_there(root).is_ok());
                        self.publish(|s| {
                            s.tools_missing = !tools;
                            s.scratch_missing = !scratch;
                        });
                        if tools && scratch {
                            in_flight = Some(self.send_check_in(in_hand.as_ref()));
                        } else {
                            next_at = Instant::now() + self.every;
                        }
                    }
                    _ = refresh.tick(), if in_hand.is_some() => self.copy_progress(&mut in_hand),
                    _ = sweeps.tick() => self.sweep(in_hand.as_ref().map(|h| h.job.asset.object_id)),
                    () = sleep_until(next_search.unwrap_or(next_at)), if next_search.is_some() && searching.is_none() => {
                        next_search = None;
                        searching = Some(self.start_search());
                    }
                    found = search_end(&mut searching) => {
                        searching = None;
                        self.searched(found);
                        next_search = if std::mem::take(&mut search_again) {
                            Some(Instant::now())
                        } else if self.finder.missing().is_empty() {
                            None
                        } else {
                            Some(Instant::now() + SEARCH_EVERY)
                        };
                    }
                }
            };
            // A search under way is left to end on its own: what it finds is
            // not kept, and the next work looks again.
            drop(searching);
            self.publish(|s| s.searching_drives = false);
            // A key refused, or `update_required`: the work ends and no request
            // is sent again. The job in hand is cancelled and reports nothing
            // (on `update_required` the server has put it back already). The
            // screens' commands are still served until the loop is stopped.
            drop(in_flight);
            self.end_job(&mut in_hand).await;
            self.publish(|s| s.connection = ended);
            // A stop that waited for the check-in refused: no job is in hand
            // now, so the loop ends, as a stop asked from here on would.
            if let Some(reply) = idle_stop.take() {
                let _ = reply.send(true);
                return;
            }
            // Only the screens' commands are served from here, and one check-in
            // asked again (`check_in_again`) after `update_required`: taken, the
            // work starts again with its answer; refused again, nothing changes.
            let mut ended = ended;
            loop {
                tokio::select! {
                    biased;
                    () = shutdown.cancelled() => return,
                    Some(command) = commands.recv() => match command {
                        Command::StopIfIdle(reply) => {
                            let _ = reply.send(true);
                            return;
                        }
                        Command::CheckInAgain(reply) if ended == Connection::UpdateRequired => {
                            // As before each check-in of the work: without its tools,
                            // or its scratch folder, the app asks for no work.
                            if !self.tools_present.ask() {
                                self.publish(|s| s.tools_missing = true);
                                let _ = reply.send(CheckedAgain::ToolsMissing);
                                continue;
                            }
                            let scratch = self
                                .scratch_watched
                                .as_deref()
                                .is_none_or(|root| scratch_there(root).is_ok());
                            self.publish(|s| {
                                s.tools_missing = false;
                                s.scratch_missing = !scratch;
                            });
                            if !scratch {
                                let _ = reply.send(CheckedAgain::ScratchMissing);
                                continue;
                            }
                            let call = self.send_check_in(None);
                            let answered = tokio::select! {
                                biased;
                                () = shutdown.cancelled() => return,
                                answered = call.answer => answered,
                            };
                            self.read_again(answered.reads);
                            match answered.answer {
                                Ok(answer) => {
                                    let _ = reply.send(CheckedAgain::Working);
                                    resumed = Some(answer);
                                    break;
                                }
                                Err(e) if e.is_update_required() => {
                                    let _ = reply.send(CheckedAgain::UpdateRequired);
                                }
                                Err(ApiError::Unauthorized) => {
                                    ended = Connection::Unauthorized;
                                    self.publish(|s| s.connection = Connection::Unauthorized);
                                    let _ = reply.send(CheckedAgain::Unauthorized);
                                }
                                Err(_) => {
                                    let _ = reply.send(CheckedAgain::Unreachable);
                                }
                            }
                        }
                        Command::CheckInAgain(reply) => {
                            let _ = reply.send(CheckedAgain::Unauthorized);
                        }
                        command => self.command(command, None),
                    }
                }
            }
        }
    }

    /// Publishes a change of the status, when it changes something.
    fn publish(&self, change: impl FnOnce(&mut Status)) {
        self.status.send_if_modified(|s| {
            let before = s.clone();
            change(s);
            *s != before
        });
    }

    fn send_check_in(&mut self, in_hand: Option<&InHand>) -> InFlight {
        let reads = self.finder.read_again();
        let mut body = CheckIn {
            app_version: self.app_version.clone(),
            gpu_encoder: self
                .ctx
                .encoders
                .gpu()
                .and_then(|e| e.name())
                .map(str::to_owned),
            paused: self.paused,
            job: in_hand.map(|h| JobInHand {
                id: h.job.id,
                progress: h.progress.percent(),
            }),
            drives: None,
        };
        let named = body.job.as_ref().map(|j| j.id);
        let call = self.check_in.clone();
        InFlight {
            named,
            answer: Box::pin(async move {
                let reads = reads.finish().await;
                body.drives = Some(reads.found());
                let answer = call.check_in(&body).await;
                Answered { reads, answer }
            }),
        }
    }

    /// Takes in what the kept drives' reads for a check-in found.
    fn read_again(&mut self, reads: Reads) {
        self.finder.read(reads);
        self.publish_drives();
    }

    /// Takes the drives wanted from an answer, and when the next search is
    /// due: at once for a drive newly wanted and not found (once the search
    /// under way ends, when one is); none while every drive is found; else,
    /// when none is due or under way, in ten minutes.
    fn schedule_search(
        &mut self,
        answer: &CheckInAnswer,
        next_search: &mut Option<Instant>,
        searching: bool,
        search_again: &mut bool,
    ) {
        let gained = self.finder.want(answer.drives.clone());
        if gained && searching {
            *search_again = true;
        } else if gained {
            *next_search = Some(Instant::now());
        } else if self.finder.missing().is_empty() {
            *next_search = None;
        } else if next_search.is_none() && !searching {
            *next_search = Some(Instant::now() + SEARCH_EVERY);
        }
        self.publish_drives();
    }

    /// Looks for the drives missing from the system's roots, on a thread
    /// that may wait: a share that does not answer holds nothing else.
    fn start_search(&self) -> JoinHandle<Searched> {
        let (host, missing) = (self.ctx.host.clone(), self.finder.missing());
        self.publish(|s| s.searching_drives = true);
        tokio::task::spawn_blocking(move || crate::drives::search(&host.drive_roots(), &missing))
    }

    /// Keeps and shows what a search found. A save that fails is not shown:
    /// the drive is used meanwhile, and found again at the next start.
    fn searched(&mut self, found: Searched) {
        if !found.is_empty() {
            let _ = settings::update(&self.ctx.data_dir, |kept| {
                for (id, drive) in &found {
                    kept.drives.insert(*id, drive.path.clone());
                }
            });
        }
        self.finder.found(found);
        self.publish(|s| s.searching_drives = false);
        self.publish_drives();
    }

    fn publish_drives(&self) {
        let drives = self.finder.status();
        self.publish(|s| s.drives = drives);
    }

    /// `named` is the job the answered check-in named: its `cancelled` is about
    /// that job, never about one started since.
    fn answered(&self, answer: CheckInAnswer, named: Option<Uuid>, in_hand: &mut Option<InHand>) {
        self.publish(|s| {
            s.name = Some(answer.name.clone());
            s.connection = Connection::Online;
        });
        if answer.cancelled
            && let Some(h) = in_hand.as_ref()
            && named == Some(h.job.id)
        {
            h.cancel.cancel();
        }
        // A job offered while one is in hand is ignored: the next check-in
        // still names the one in hand.
        if let Some(job) = answer.job
            && in_hand.is_none()
        {
            *in_hand = Some(self.start_job(job));
        }
    }

    fn start_job(&self, job: Job) -> InHand {
        let progress = Arc::new(Progress::default());
        let cancel = CancellationToken::new();
        self.ctx.host.keep_awake(true);
        let task = tokio::spawn({
            let (ctx, run, job, progress, cancel, waits) = (
                self.ctx.clone(),
                self.run.clone(),
                job.clone(),
                progress.clone(),
                cancel.clone(),
                self.waits,
            );
            async move {
                // The run on a task of its own, so that a panic in it is
                // caught here and the job still reported.
                let mut inner = AbortOnDrop(tokio::spawn({
                    let (ctx, job, progress, cancel) =
                        (ctx.clone(), job.clone(), progress.clone(), cancel.clone());
                    async move { run.run(&ctx, &job, &progress, &cancel, &waits).await }
                }));
                match (&mut inner.0).await {
                    Ok(outcome) => outcome,
                    Err(_) => report_lost(&ctx, &job, &cancel, &waits).await,
                }
            }
        });
        self.publish(|s| {
            s.job = Some(JobStatus {
                id: job.id,
                file: job.asset.name.clone(),
                recipe: job.recipe_name.clone(),
                stage: Stage::Downloading,
                percent: 0,
            });
        });
        InHand {
            job,
            progress,
            cancel,
            task,
            stage: Stage::Downloading,
        }
    }

    fn copy_progress(&self, in_hand: &mut Option<InHand>) {
        let Some(h) = in_hand.as_mut() else {
            return;
        };
        let (percent, stage) = (h.progress.percent(), h.progress.stage());
        // At a new stage the download is over and its original is in the
        // cache: the last fraction of a download is reported before the file
        // gets its name, so its percent alone does not say so.
        let space = (stage != h.stage).then(|| self.space());
        h.stage = stage;
        self.publish(|s| {
            if let Some(job) = s.job.as_mut() {
                job.percent = percent;
                job.stage = stage;
            }
            if let Some((bytes, free)) = space {
                s.cache_bytes = bytes;
                s.scratch_free_bytes = free;
            }
        });
    }

    /// Records a job that ended, however it ended.
    fn finished(&self, ended: &InHand, outcome: Outcome) {
        self.ctx.host.keep_awake(false);
        let mut counted = None;
        let (result, reason, detail, encoder) = match outcome {
            Outcome::Done {
                encoder,
                variant_bytes,
            } => {
                counted = self.counted(&ended.job, variant_bytes);
                ("done", None, None, encoder)
            }
            Outcome::Failed { reason, detail, .. } => (
                "failed",
                Some(reason),
                (!detail.is_empty()).then_some(detail),
                None,
            ),
            Outcome::Cancelled | Outcome::Gone | Outcome::Unauthorized => {
                ("cancelled", None, None, None)
            }
        };
        let finished = Finished {
            file: ended.job.asset.name.clone(),
            recipe: ended.job.recipe_name.clone(),
            result: result.into(),
            reason,
            detail,
            encoder: encoder.map(|e| e.label().to_owned()),
            at: OffsetDateTime::from(now()),
        };
        let (bytes, free) = self.space();
        let given_up = self.ctx.encoders.gpu_given_up();
        self.publish(|s| {
            s.job = None;
            s.gpu_given_up = given_up;
            s.recent.insert(0, finished);
            s.recent.truncate(RECENT);
            s.cache_bytes = bytes;
            s.scratch_free_bytes = free;
            if let Some(stats) = counted {
                s.stats = stats;
            }
        });
    }

    /// The counters with `job`, done with a variant of `variant_bytes`,
    /// added and saved; none for a kind the app does not know. A save that
    /// fails fails nothing and is not shown: the counters go on in memory
    /// and the next job's save tries again.
    fn counted(&self, job: &Job, variant_bytes: u64) -> Option<Stats> {
        let mut stats = self.status.borrow().stats;
        let counts = match job.kind {
            Kind::Image => &mut stats.images,
            Kind::Video => &mut stats.videos,
            Kind::Other => return None,
        };
        counts.add(job.asset.size, variant_bytes);
        let _ = stats::save(&self.ctx.data_dir, &stats);
        Some(stats)
    }

    /// Cancels the job in hand and waits for it: a cancelled job reports nothing.
    async fn end_job(&self, in_hand: &mut Option<InHand>) {
        let Some(h) = in_hand.as_ref() else {
            return;
        };
        h.cancel.cancel();
        let outcome = job_end(in_hand).await;
        if let Some(ended) = in_hand.take() {
            self.finished(&ended, outcome);
        }
    }

    fn command(&mut self, command: Command, in_hand: Option<&InHand>) {
        match command {
            Command::Paused(paused) => {
                self.paused = paused;
                self.publish(|s| s.paused = paused);
            }
            Command::ForceSoftware(on) => {
                self.ctx.encoders.set_force_software(on);
                self.publish(|s| s.force_software = on);
            }
            Command::Limits(limits) => {
                *self.ctx.limits.lock().unwrap_or_else(|e| e.into_inner()) =
                    JobLimits::from(&limits);
                self.ctx.encoders.set_gpu_failures(limits.gpu_failures);
                let given_up = self.ctx.encoders.gpu_given_up();
                self.publish(|s| {
                    s.limits = limits;
                    s.gpu_given_up = given_up;
                });
            }
            // Never reached: each loop answers it itself, knowing whether a
            // check-in is out. `false` would change nothing.
            Command::StopIfIdle(reply) => {
                let _ = reply.send(false);
            }
            // At work (or still looking for the GPU): nothing to ask again.
            Command::CheckInAgain(reply) => {
                let _ = reply.send(CheckedAgain::Working);
            }
            // Only the work's loop searches.
            Command::SearchDrives => {}
            Command::DriveChosen(location, path) => {
                self.finder.chosen(location, path);
                self.publish_drives();
            }
            Command::ClearCache(reply) => {
                // The original of the job in hand stays, and its download's part
                // with it: no other download runs.
                let in_use = in_hand.map(|h| h.job.asset.object_id);
                let freed = self.ctx.cache.clear(in_use).unwrap_or(0);
                self.publish_space();
                let _ = reply.send(freed);
            }
        }
    }

    /// Removes the originals kept too long, never `in_use`'s.
    fn sweep(&self, in_use: Option<Uuid>) {
        let _ = self.ctx.cache.sweep(now(), in_use);
        self.publish_space();
    }

    /// The bytes of the cache, and the bytes free on the scratch root's
    /// volume (none when the system cannot be asked).
    fn space(&self) -> (u64, Option<u64>) {
        let free = self.ctx.host.free_space(&self.ctx.scratch_dir).ok();
        (self.ctx.cache.bytes(), free)
    }

    fn publish_space(&self) {
        let (bytes, free) = self.space();
        self.publish(|s| {
            s.cache_bytes = bytes;
            s.scratch_free_bytes = free;
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_proof_removes_only_the_folders_it_made() {
        let dir = tempfile::tempdir().unwrap();
        let theirs = dir.path().join("theirs");
        std::fs::create_dir(&theirs).unwrap();
        std::fs::write(theirs.join("mine.txt"), b"mine").unwrap();
        let root = theirs.join("a").join("b").join("lightkeeper-transcoder");
        let refused = |_: &Path| Err(std::io::Error::other("read-only"));
        let remove = |dir: &Path| {
            let _ = std::fs::remove_dir(dir);
        };
        assert!(prove_with(&root, refused, remove).is_err());
        assert!(!theirs.join("a").exists(), "a folder it made is left");
        assert_eq!(std::fs::read(theirs.join("mine.txt")).unwrap(), b"mine");
        let empty = dir.path().join("empty");
        std::fs::create_dir(&empty).unwrap();
        assert!(prove_with(&empty.join("x"), refused, remove).is_err());
        assert!(empty.is_dir());
        assert!(!empty.join("x").exists());
        assert!(prove_writable(&root).is_ok());
        assert!(root.is_dir());
        assert!(!root.join(WRITE_PROOF).exists());
    }

    /// A link to a folder whose target is not there (a junction to a drive
    /// that is unplugged) was not made by the proof: it stays.
    #[test]
    fn a_failed_proof_leaves_a_dangling_link_alone() {
        let dir = tempfile::tempdir().unwrap();
        let link = dir.path().join("scratch");
        let target = dir.path().join("unplugged");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&target, &link).unwrap();
        #[cfg(windows)]
        if let Err(e) = std::os::windows::fs::symlink_dir(&target, &link) {
            // Making a directory link needs a privilege (or Developer Mode)
            // the machine may not grant; only then is this case not tried.
            // The workflow's runner grants it, and there the case must run:
            // it is the only proof on Windows that a dangling link stays.
            assert!(
                std::env::var_os("GITHUB_ACTIONS").is_none(),
                "a directory link cannot be made on the runner ({e})"
            );
            eprintln!("a directory link cannot be made here ({e}): the case is not tried");
            return;
        }
        let root = link.join("lightkeeper-transcoder");
        // The removals asked for, whatever the system makes of them (a Mac
        // refuses to remove a link as a folder; Windows removes a junction).
        let asked = std::sync::Mutex::new(Vec::new());
        let failed = prove_with(
            &root,
            |file| std::fs::write(file, b"lightkeeper transcoder"),
            |dir| asked.lock().unwrap().push(dir.to_owned()),
        );
        assert!(failed.is_err(), "the target is not there");
        assert_eq!(*asked.lock().unwrap(), Vec::<PathBuf>::new());
        assert!(prove_writable(&root).is_err());
        assert!(
            std::fs::symlink_metadata(&link).is_ok(),
            "the link was removed"
        );
        assert!(!target.exists());
    }
}
