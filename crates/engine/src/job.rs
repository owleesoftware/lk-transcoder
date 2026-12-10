//! One job from its start to its end: fetch the original, make the image or
//! the video, send it, report.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use serde::Serialize;
use tokio_util::sync::CancellationToken;

use crate::api::{
    ApiError, Client, ImageSettings, Job, Kind, PictureSettings, Reason, VideoSettings,
};
use crate::cache::Cache;
use crate::download::{Hash, Pacing, fetch_original_patiently};
use crate::error::JobError;
use crate::hash::hash_file;
use crate::host::Host;
use crate::image::{Made, make_image};
use crate::picture::make_picture;
use crate::settings::JobLimits;
use crate::tools::Tools;
use crate::upload::send_result_with;
use crate::video::{Encoder, make_video};

const OTHER_KIND: &str = "this version of the app cannot do this kind of job";
const UNREADABLE_SETTINGS: &str = "settings the app cannot read";
/// The first wait for a server that does not answer.
const SERVER_WAIT: Duration = Duration::from_secs(5);
/// The longest wait is this many first waits: 60 seconds.
pub(crate) const SERVER_WAIT_CAP: u32 = 12;

/// The waits of a job, which tests shorten.
#[derive(Debug, Clone, Copy)]
pub struct Waits {
    /// The first wait before a call to the server that got no answer is made
    /// again; each next wait is twice the last, up to twelve of these.
    pub server_unit: Duration,
    /// The waits of the transfers from and to a bucket.
    pub transfer: Pacing,
}

impl Default for Waits {
    fn default() -> Waits {
        Waits {
            server_unit: SERVER_WAIT,
            transfer: Pacing::default(),
        }
    }
}

/// How a call to the server ended when it did not give its answer, once
/// `patiently` has waited out every time it got none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Stopped {
    Cancelled,
    Unauthorized,
    Gone,
    Refused { status: u16, code: String },
    Unreadable,
}

/// The detail of a job failed by an answer of the server that cannot be read.
const UNREADABLE_ANSWER: &str = "the server's answer cannot be read";

impl Stopped {
    /// What the job ends with. A refusal and an answer that cannot be read fail
    /// the step that made the call: `failed` makes its error from the detail.
    pub(crate) fn into_error(self, failed: fn(String) -> JobError) -> JobError {
        match self {
            Stopped::Cancelled => JobError::Cancelled,
            Stopped::Unauthorized => JobError::Unauthorized,
            Stopped::Gone => JobError::Gone,
            Stopped::Refused { code, .. } if !code.is_empty() => failed(code),
            Stopped::Refused { status, .. } => failed(format!("the server answered {status}")),
            Stopped::Unreadable => failed(UNREADABLE_ANSWER.into()),
        }
    }
}

/// Makes a call to the server until it answers or `cancel` fires. No answer,
/// a timeout, a 5xx, a 408 and a 429 are waited out: the first wait is `unit`,
/// each next one twice the last, up to `SERVER_WAIT_CAP` units. An answer that
/// cannot be read is not asked again.
pub(crate) async fn patiently<T, F, Fut>(
    cancel: &CancellationToken,
    unit: Duration,
    mut call: F,
) -> Result<T, Stopped>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<T, ApiError>>,
{
    let mut wait = unit;
    loop {
        let answer = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(Stopped::Cancelled),
            answer = call() => answer,
        };
        match answer {
            Ok(value) => return Ok(value),
            Err(ApiError::Unauthorized) => return Err(Stopped::Unauthorized),
            Err(ApiError::Gone) => return Err(Stopped::Gone),
            Err(ApiError::Refused { status, code }) if !matches!(status, 408 | 429) => {
                return Err(Stopped::Refused { status, code });
            }
            Err(ApiError::Unreadable) => return Err(Stopped::Unreadable),
            Err(ApiError::Refused { .. } | ApiError::Unreachable(_)) => {}
        }
        tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(Stopped::Cancelled),
            () = tokio::time::sleep(wait) => {}
        }
        wait = (wait * 2).min(unit * SERVER_WAIT_CAP);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Stage {
    Downloading,
    Encoding,
    Uploading,
}

impl Stage {
    /// The percent the stage starts at, and how many it covers.
    fn span(self) -> (u8, u8) {
        match self {
            Stage::Downloading => (0, 10),
            Stage::Encoding => (10, 80),
            Stage::Uploading => (90, 10),
        }
    }
}

/// What the check-in reports and the screen shows, written by the job as it goes.
/// Within a job the percent only rises, and is 100 only once `done` succeeded.
#[derive(Debug, Default)]
pub struct Progress {
    stage: AtomicU8,
    percent: AtomicU8,
}

impl Progress {
    pub fn percent(&self) -> u8 {
        self.percent.load(Ordering::SeqCst)
    }

    pub fn stage(&self) -> Stage {
        match self.stage.load(Ordering::SeqCst) {
            0 => Stage::Downloading,
            1 => Stage::Encoding,
            _ => Stage::Uploading,
        }
    }

    fn start(&self) {
        self.stage.store(Stage::Downloading as u8, Ordering::SeqCst);
        self.percent.store(0, Ordering::SeqCst);
    }

    /// `fraction` of `stage` is done, 0.0 to 1.0. A stage's own count may start
    /// again (a download's new try): the highest percent is kept.
    pub(crate) fn report(&self, stage: Stage, fraction: f32) {
        let (start, span) = stage.span();
        let within = (fraction.clamp(0.0, 1.0) * f32::from(span)).floor() as u8;
        self.stage.fetch_max(stage as u8, Ordering::SeqCst);
        self.percent
            .fetch_max((start + within.min(span)).min(100), Ordering::SeqCst);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// `encoder`: what made a video; none for an image. `variant_bytes`:
    /// the size of the result sent.
    Done {
        encoder: Option<Encoder>,
        variant_bytes: u64,
    },
    /// `reason` is a `Reason`'s wire name, or the server's own code.
    /// `reported`: the server took the `fail`, or failed the job itself; not
    /// when it refused the `fail` or answered it in a way that cannot be read.
    Failed {
        reason: String,
        detail: String,
        reported: bool,
    },
    /// Cancelled: by the server's check-in, or because the loop stopped.
    Cancelled,
    /// No longer the app's: a job route answered 404. The server was told
    /// nothing. This includes a `done` that got no answer and then a 404: the
    /// variant may well be stored.
    Gone,
    Unauthorized,
}

impl Outcome {
    /// The job ended and the server may not know it: it may hand the job out
    /// again at once.
    pub fn unreported(&self) -> bool {
        matches!(
            self,
            Outcome::Gone
                | Outcome::Failed {
                    reported: false,
                    ..
                }
        )
    }
}

pub struct JobContext {
    pub client: Client,
    pub cache: Cache,
    pub tools: Tools,
    pub host: Arc<dyn Host>,
    /// The app's data folder, named in no failure's detail.
    pub data_dir: PathBuf,
    /// The scratch root, which holds `originals/` and `work/`: the data
    /// folder, or the app's folder in the one chosen. Named in no detail.
    pub scratch_dir: PathBuf,
    /// `work/` in the scratch root.
    pub work_dir: PathBuf,
    pub encoders: Encoders,
    /// The limits a job starting now works to, read once as it starts: a
    /// change applies from the next job.
    pub limits: Mutex<JobLimits>,
}

/// What may encode a video: the GPU encoder the engine found at its start,
/// the switch "Always encode in software", how many GPU encodes in a row
/// failed, and how many may (the device's `gpuFailures`; none: any number).
/// A job reads them once, as it starts, so a change of the switch or of the
/// count applies from the next job.
#[derive(Debug, Default)]
pub struct Encoders {
    gpu: OnceLock<Encoder>,
    force_software: AtomicBool,
    gpu_failures: AtomicU32,
    gpu_failure_limit: Mutex<Option<u32>>,
}

impl Encoders {
    /// Sets the GPU encoder found; only the first one set counts.
    pub fn found(&self, gpu: Encoder) {
        let _ = self.gpu.set(gpu);
    }

    /// The GPU encoder found, whatever the switch says.
    pub fn gpu(&self) -> Option<Encoder> {
        self.gpu.get().copied()
    }

    pub fn set_force_software(&self, on: bool) {
        self.force_software.store(on, Ordering::SeqCst);
    }

    pub fn force_software(&self) -> bool {
        self.force_software.load(Ordering::SeqCst)
    }

    /// A GPU encode ended: `made_it`, or it failed and the video was made
    /// again in software. A success starts the count again.
    pub fn gpu_ended(&self, made_it: bool) {
        if made_it {
            self.gpu_failures.store(0, Ordering::SeqCst);
        } else {
            self.gpu_failures.fetch_add(1, Ordering::SeqCst);
        }
    }

    /// How many GPU encodes in a row failed.
    pub fn gpu_failures(&self) -> u32 {
        self.gpu_failures.load(Ordering::SeqCst)
    }

    /// Sets how many GPU encodes in a row may fail before the GPU is given
    /// up; `None`: it never is.
    pub fn set_gpu_failures(&self, limit: Option<u32>) {
        *self
            .gpu_failure_limit
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = limit;
    }

    /// The GPU failed as many times in a row as the device allows: no job
    /// uses it again until the app is started again (or the count is raised).
    pub fn gpu_given_up(&self) -> bool {
        let limit = *self
            .gpu_failure_limit
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        limit.is_some_and(|most| self.gpu_failures() >= most)
    }

    /// The GPU encoder a job starting now may use (`make_video`'s `gpu`): none
    /// when none was found, the switch is on, or the GPU was given up.
    pub fn for_a_job(&self) -> Option<Encoder> {
        self.gpu()
            .filter(|_| !self.force_software() && !self.gpu_given_up())
    }
}

pub async fn run_job(
    ctx: &JobContext,
    job: &Job,
    progress: &Progress,
    cancel: &CancellationToken,
) -> Outcome {
    run_job_with(ctx, job, progress, cancel, &Waits::default()).await
}

/// Runs the job in `work_dir/<job id>`, which is removed however the job ends,
/// and reports a failure with `fail`. A call the server does not answer is made
/// again until it answers or the job is cancelled: a job never fails because
/// the server was away.
pub async fn run_job_with(
    ctx: &JobContext,
    job: &Job,
    progress: &Progress,
    cancel: &CancellationToken,
    waits: &Waits,
) -> Outcome {
    progress.start();
    // A `Uuid` written as text holds no separator: the job names no other directory.
    let work = WorkDir::make(ctx.work_dir.join(job.id.to_string()));
    let made = match &work {
        Ok(work) => produce(ctx, job, &work.0, progress, cancel, waits).await,
        Err(error) => Err(JobError::Encoder(error.clone())),
    };
    let outcome = finish(ctx, job, made, cancel, waits).await;
    drop(work);
    outcome
}

async fn produce(
    ctx: &JobContext,
    job: &Job,
    work: &Path,
    progress: &Progress,
    cancel: &CancellationToken,
    waits: &Waits,
) -> Result<Sent, JobError> {
    // A picture job (`THUMB`, `PREVIEW`, `SCRUB`) is an image job whose
    // settings name its `sources`, which a user's recipe cannot send.
    let recipe = match job.kind {
        Kind::Image if job.settings.get("sources").is_some() => Recipe::Picture(settings_of(job)?),
        Kind::Image => Recipe::Image(settings_of(job)?),
        Kind::Video => Recipe::Video(settings_of(job)?),
        Kind::Other => return Err(JobError::Unsupported(OTHER_KIND.into())),
    };
    if let Recipe::Picture(settings) = &recipe {
        // It reads only what it needs of the original, and gives its hash
        // only when it downloaded the whole of it from R2.
        let (made, hash) = make_picture(ctx, job, settings, work, progress, cancel, waits).await?;
        send_hash(ctx, job, hash, cancel).await;
        return send(ctx, job, made, progress, cancel, waits).await;
    }
    // Read once, as the job starts: a change of the switch or of a limit
    // applies from the next job.
    let gpu = ctx.encoders.for_a_job();
    let limits = *ctx.limits.lock().unwrap_or_else(|e| e.into_inner());
    let fetched = fetch_original_patiently(
        &ctx.client,
        &ctx.cache,
        ctx.host.as_ref(),
        job,
        &|f| progress.report(Stage::Downloading, f),
        cancel,
        &waits.transfer,
        waits.server_unit,
    )
    .await?;
    let source = fetched.path;
    let encoding = |f| progress.report(Stage::Encoding, f);
    let make = async {
        match &recipe {
            Recipe::Image(settings) => {
                make_image(
                    &ctx.tools, &source, settings, work, &encoding, cancel, &limits,
                )
                .await
            }
            // Taken above.
            Recipe::Picture(_) => unreachable!("a picture job is made by make_picture"),
            Recipe::Video(settings) => {
                room_to_encode(ctx.host.as_ref(), work, job.asset.size)?;
                make_video(
                    &ctx.tools,
                    &source,
                    settings,
                    gpu,
                    work,
                    &encoding,
                    cancel,
                    &limits,
                    &|made_it| ctx.encoders.gpu_ended(made_it),
                )
                .await
            }
        }
    };
    // The hash goes beside the encode, and is sent before `done` or `fail`:
    // after them the job is no longer this app's, and the route answers 404.
    let (made, ()) = tokio::join!(make, send_hash(ctx, job, fetched.hash, cancel));
    send(ctx, job, made?, progress, cancel, waits).await
}

/// Sends the result made and answers what was sent.
async fn send(
    ctx: &JobContext,
    job: &Job,
    made: Made,
    progress: &Progress,
    cancel: &CancellationToken,
    waits: &Waits,
) -> Result<Sent, JobError> {
    send_result_with(
        &ctx.client,
        job.id,
        &made,
        &|f| progress.report(Stage::Uploading, f),
        cancel,
        waits,
    )
    .await?;
    Ok(Sent {
        encoder: made.encoder,
        bytes: made.size,
    })
}

struct Sent {
    encoder: Option<Encoder>,
    bytes: u64,
}

/// Sends the original's content hash `hash` gives: the one made as it was
/// downloaded, or, for an original on a drive, one made by reading the file
/// once. Sent once, and never a reason for the job to fail or wait on the
/// server: a refusal, a 404 (from a server without the route too) or no
/// answer is let go, as is a file that cannot be read.
async fn send_hash(ctx: &JobContext, job: &Job, hash: Hash, cancel: &CancellationToken) {
    let hash = match hash {
        Hash::NotWanted => return,
        Hash::Made(hash) => hash,
        Hash::ToRead(source) => match hash_file(&source, cancel).await {
            Some(hash) => hash,
            None => return,
        },
    };
    tokio::select! {
        biased;
        () = cancel.cancelled() => {}
        _ = ctx.client.source_hash(job.id, &hash) => {}
    }
}

/// A video's encode needs at least its original's size free on the volume of
/// the work directory. The download's check leaves that much only when it
/// ran: an original found in the cache skips it.
pub(crate) fn room_to_encode(host: &dyn Host, work: &Path, needed: u64) -> Result<(), JobError> {
    let free = host
        .free_space(work)
        .map_err(|_| JobError::NoSpace("the free space cannot be read".into()))?;
    if free < needed {
        return Err(JobError::NoSpace(format!(
            "needs {needed} bytes free, has {free}"
        )));
    }
    Ok(())
}

enum Recipe {
    Image(ImageSettings),
    Picture(PictureSettings),
    Video(VideoSettings),
}

/// The job's settings as `T`; settings that do not decode are an `Encoder` error.
/// A `metadata` that is there and is neither `KEEP` nor `STRIP` fails the
/// job naming it, before the rest is read. Only settings without the field
/// are `KEEP`: `null` is a value the server never sends, and fails as any
/// other.
fn settings_of<T: serde::de::DeserializeOwned>(job: &Job) -> Result<T, JobError> {
    match job.settings.get("metadata") {
        None => {}
        Some(serde_json::Value::String(text)) if text == "KEEP" || text == "STRIP" => {}
        Some(value) => {
            let text = match value {
                serde_json::Value::String(text) => text.clone(),
                other => other.to_string(),
            };
            return Err(JobError::Encoder(format!(
                "a metadata setting the app does not know ({})",
                crate::video::quoted(&text)
            )));
        }
    }
    serde_json::from_value(job.settings.clone())
        .map_err(|_| JobError::Encoder(UNREADABLE_SETTINGS.into()))
}

/// The outcome of a job, with its failure reported when it is the app's to report.
async fn finish(
    ctx: &JobContext,
    job: &Job,
    made: Result<Sent, JobError>,
    cancel: &CancellationToken,
    waits: &Waits,
) -> Outcome {
    let (reason, detail) = match made {
        Ok(sent) => {
            return Outcome::Done {
                encoder: sent.encoder,
                variant_bytes: sent.bytes,
            };
        }
        Err(error) => match error {
            JobError::Unsupported(detail) => (Reason::UnsupportedInput, detail),
            JobError::Encoder(detail) => (Reason::EncoderError, detail),
            JobError::Download(detail) => (Reason::DownloadFailed, detail),
            JobError::Upload(detail) => (Reason::UploadFailed, detail),
            JobError::NoSpace(detail) => (Reason::NoSpace, detail),
            // The server failed the job itself (`output`, for one of its four codes).
            JobError::Refused(code) => {
                return Outcome::Failed {
                    reason: code,
                    detail: String::new(),
                    reported: true,
                };
            }
            JobError::Cancelled => return Outcome::Cancelled,
            JobError::Gone => return Outcome::Gone,
            JobError::Unauthorized => return Outcome::Unauthorized,
        },
    };
    // Sent to the server and shown in the app: never the account's name.
    let detail = without_folders(&detail, &ctx.data_dir, &ctx.scratch_dir);
    report(ctx, job, reason, detail, cancel, waits).await
}

/// Sends `fail`, patiently, and answers the outcome.
async fn report(
    ctx: &JobContext,
    job: &Job,
    reason: Reason,
    detail: String,
    cancel: &CancellationToken,
    waits: &Waits,
) -> Outcome {
    let reported = patiently(cancel, waits.server_unit, || {
        ctx.client.fail(job.id, reason, &detail)
    })
    .await;
    let failed = |reported| Outcome::Failed {
        reason: wire_name(reason).into(),
        detail: detail.clone(),
        reported,
    };
    match reported {
        Ok(()) => failed(true),
        // A refusal of the report (a reason or detail it does not take), or an
        // answer to it that cannot be read, still ends the job as failed; the
        // server does not know it.
        Err(Stopped::Refused { .. } | Stopped::Unreadable) => failed(false),
        Err(Stopped::Cancelled) => Outcome::Cancelled,
        Err(Stopped::Gone) => Outcome::Gone,
        Err(Stopped::Unauthorized) => Outcome::Unauthorized,
    }
}

/// `detail` with the data directory's path taken out: a tool's last line
/// often quotes a file, and its path holds the name of the system's account.
pub(crate) fn without_data_dir(detail: &str, data_dir: &Path) -> String {
    without(detail, &[(data_dir, DATA_WORD)])
}

/// `detail` with the data folder's path and the scratch root's taken out, as
/// `without_data_dir` does. The scratch root that is the data folder itself
/// is the data folder.
pub(crate) fn without_folders(detail: &str, data_dir: &Path, scratch_dir: &Path) -> String {
    if scratch_dir == data_dir {
        return without_data_dir(detail, data_dir);
    }
    without(
        detail,
        &[(data_dir, DATA_WORD), (scratch_dir, SCRATCH_WORD)],
    )
}

const DATA_WORD: &str = "<data folder>";
const SCRATCH_WORD: &str = "<scratch folder>";

/// `detail` with each folder's path, as written and with `/` for `\`,
/// replaced by its word; a folder inside another is replaced first, whole.
/// A detail that ends in the start of a path (cut at its last characters)
/// ends in the word instead.
fn without(detail: &str, folders: &[(&Path, &str)]) -> String {
    let mut forms: Vec<(String, &str)> = folders
        .iter()
        .map(|(dir, word)| (dir.to_string_lossy().into_owned(), *word))
        .filter(|(text, _)| !text.is_empty())
        .flat_map(|(text, word)| {
            let slashed = text.replace('\\', "/");
            [(text, word), (slashed, word)]
        })
        .collect();
    // The longest first: a path inside another is not cut in two.
    forms.sort_by_key(|(form, _)| std::cmp::Reverse(form.len()));
    let mut detail = detail.to_owned();
    for (form, word) in &forms {
        detail = detail.replace(form.as_str(), word);
    }
    let cut = detail
        .char_indices()
        .map(|(at, _)| at)
        .filter(|&at| detail.len() - at >= 4)
        .find_map(|at| {
            forms
                .iter()
                .find(|(form, _)| form.starts_with(&detail[at..]))
                .map(|(_, word)| (at, *word))
        });
    if let Some((at, word)) = cut {
        detail.truncate(at);
        detail.push_str(word);
    }
    detail
}

/// The detail of a job whose run ended without an outcome (it panicked).
pub(crate) const LOST_JOB: &str = "the job stopped unexpectedly";

/// A job whose run was lost: its work directory removed and `encoder_error`
/// reported, so the server does not hand it out again as if it still ran.
pub(crate) async fn report_lost(
    ctx: &JobContext,
    job: &Job,
    cancel: &CancellationToken,
    waits: &Waits,
) -> Outcome {
    let _ = std::fs::remove_dir_all(ctx.work_dir.join(job.id.to_string()));
    report(
        ctx,
        job,
        Reason::EncoderError,
        LOST_JOB.to_owned(),
        cancel,
        waits,
    )
    .await
}

fn wire_name(reason: Reason) -> &'static str {
    match reason {
        Reason::UnsupportedInput => "unsupported_input",
        Reason::EncoderError => "encoder_error",
        Reason::DownloadFailed => "download_failed",
        Reason::UploadFailed => "upload_failed",
        Reason::NoSpace => "no_space",
    }
}

/// The work directory of one job, removed when the job ends however it ends,
/// the future dropped included.
struct WorkDir(PathBuf);

impl WorkDir {
    /// Made empty: what a job before it left there (the app stopped) goes first.
    fn make(path: PathBuf) -> Result<WorkDir, String> {
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path)
            .map_err(|_| "the work directory cannot be made".to_owned())?;
        Ok(WorkDir(path))
    }
}

impl Drop for WorkDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_detail_never_names_the_data_directory() {
        let dir = if cfg!(windows) {
            Path::new(r"C:\Users\First Last\AppData\Local\software.owlee.lightkeeper.transcoder")
        } else {
            Path::new(
                "/Users/first.last/Library/Application Support/software.owlee.lightkeeper.transcoder",
            )
        };
        let text = dir.display().to_string();
        let slashed = text.replace('\\', "/");
        let cases = [
            (
                format!(
                    "VipsForeignLoad: \"{text}{sep}originals{sep}abc\" is not a known file format",
                    sep = std::path::MAIN_SEPARATOR
                ),
                format!(
                    "VipsForeignLoad: \"<data folder>{sep}originals{sep}abc\" is not a known file format",
                    sep = std::path::MAIN_SEPARATOR
                ),
            ),
            // libvips may be given, and quote, the path with `/`.
            (
                format!("{slashed}/work/1/next.webp: write error"),
                "<data folder>/work/1/next.webp: write error".to_owned(),
            ),
            (
                format!("{text} and {text}"),
                "<data folder> and <data folder>".to_owned(),
            ),
            ("vips said no".to_owned(), "vips said no".to_owned()),
        ];
        for (given, expected) in cases {
            assert_eq!(without_data_dir(&given, dir), expected);
        }
        let cut: String = format!("error: {text}").chars().take(30).collect();
        assert_eq!(without_data_dir(&cut, dir), "error: <data folder>");
    }

    #[test]
    fn a_detail_names_neither_the_data_nor_the_scratch_folder() {
        let (data, scratch) = if cfg!(windows) {
            (
                Path::new(
                    r"C:\Users\First Last\AppData\Local\software.owlee.lightkeeper.transcoder",
                ),
                Path::new(r"D:\Scratch of First Last\lightkeeper-transcoder"),
            )
        } else {
            (
                Path::new(
                    "/Users/first.last/Library/Application Support/software.owlee.lightkeeper.transcoder",
                ),
                Path::new("/Volumes/Scratch of First Last/lightkeeper-transcoder"),
            )
        };
        let sep = std::path::MAIN_SEPARATOR;
        let (data_text, scratch_text) = (data.display().to_string(), scratch.display().to_string());
        let slashed = scratch_text.replace('\\', "/");
        let cases = [
            (
                format!(
                    "VipsForeignLoad: \"{scratch_text}{sep}originals{sep}abc\" is not a known file format"
                ),
                format!(
                    "VipsForeignLoad: \"<scratch folder>{sep}originals{sep}abc\" is not a known file format"
                ),
            ),
            (
                format!("{slashed}/work/1/next.webp: write error"),
                "<scratch folder>/work/1/next.webp: write error".to_owned(),
            ),
            (
                format!("{data_text}{sep}tools and {scratch_text}{sep}work"),
                format!("<data folder>{sep}tools and <scratch folder>{sep}work"),
            ),
            ("vips said no".to_owned(), "vips said no".to_owned()),
        ];
        for (given, expected) in cases {
            assert_eq!(without_folders(&given, data, scratch), expected);
        }
        for (text, word) in [
            (&scratch_text, "<scratch folder>"),
            (&data_text, "<data folder>"),
        ] {
            let cut: String = format!("error: {text}").chars().take(30).collect();
            assert_eq!(
                without_folders(&cut, data, scratch),
                format!("error: {word}")
            );
        }
        let given = format!("{data_text}{sep}originals{sep}abc: bad");
        assert_eq!(
            without_folders(&given, data, data),
            format!("<data folder>{sep}originals{sep}abc: bad")
        );
        let inner = data.join("mine").join("lightkeeper-transcoder");
        let given = format!("{}{sep}work: full", inner.display());
        assert_eq!(
            without_folders(&given, data, &inner),
            format!("<scratch folder>{sep}work: full")
        );
    }
}
