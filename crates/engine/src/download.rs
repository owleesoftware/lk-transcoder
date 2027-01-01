//! The download of an original from its signed address into the cache, or,
//! for a picture job, into its work directory; and where a picture job finds
//! its original (`locate_original`) before it reads a byte of it.
//!
//! The address is a secret and belongs to a bucket, not to the server: the
//! `GET` goes through a plain client that never holds the API key, and no
//! error, detail or log line ever holds the address or its host.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use reqwest::redirect::Policy;
use tokio::io::AsyncWriteExt;
use tokio_util::sync::CancellationToken;

use crate::api::{ApiError, Client, Job};
use crate::cache::Cache;
use crate::code::store_out_of_reach;
use crate::error::JobError;
use crate::hash::ContentHash;
use crate::host::Host;
use crate::job::{Stopped, patiently};

const TRIES: u32 = 3;
/// Said of a store on a tailnet that cannot be connected to.
pub(crate) const OUT_OF_REACH: &str = "the store is not reachable from this network.";

/// The two waits of a download, which tests shorten.
#[derive(Debug, Clone, Copy)]
pub struct Pacing {
    /// The wait before the second try is one unit, before the third two.
    pub retry_unit: Duration,
    /// A transfer is given up when no byte arrives for this long.
    pub idle_limit: Duration,
}

impl Default for Pacing {
    fn default() -> Pacing {
        Pacing {
            retry_unit: Duration::from_secs(1),
            idle_limit: Duration::from_secs(60),
        }
    }
}

/// How one try ended when it did not give the file.
enum Failed {
    /// The job ends with this at once.
    End(JobError),
    /// This try failed, with what to say if it was the last.
    Try(String),
}

fn failed(detail: impl Into<String>) -> Failed {
    Failed::Try(detail.into())
}

/// The original fetched, and what is known of its content hash.
pub(crate) struct Fetched {
    pub path: PathBuf,
    pub hash: Hash,
}

/// The content hash the server wants of the original (`hashWanted`).
pub(crate) enum Hash {
    /// Not wanted, or not asked: an original from the cache is used without
    /// asking `source`.
    NotWanted,
    /// Made from the bytes as they were downloaded.
    Made(String),
    /// Wanted of an original on a drive, at this path, which the job reads
    /// for it.
    ToRead(PathBuf),
}

pub async fn fetch_original(
    client: &Client,
    cache: &Cache,
    host: &dyn Host,
    job: &Job,
    progress: &(dyn Fn(f32) + Sync),
    cancel: &CancellationToken,
) -> Result<PathBuf, JobError> {
    fetch_original_with(
        client,
        cache,
        host,
        job,
        progress,
        cancel,
        &Pacing::default(),
    )
    .await
}

pub async fn fetch_original_with(
    client: &Client,
    cache: &Cache,
    host: &dyn Host,
    job: &Job,
    progress: &(dyn Fn(f32) + Sync),
    cancel: &CancellationToken,
    pacing: &Pacing,
) -> Result<PathBuf, JobError> {
    fetch(client, cache, host, job, progress, cancel, pacing, None)
        .await
        .map(|fetched| fetched.path)
}

/// `fetch_original_with` for a job: a `source` the server does not answer is
/// asked again, the wait starting at `server_unit`, until it answers or the job
/// is cancelled (see `job::patiently`), instead of failing the try.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn fetch_original_patiently(
    client: &Client,
    cache: &Cache,
    host: &dyn Host,
    job: &Job,
    progress: &(dyn Fn(f32) + Sync),
    cancel: &CancellationToken,
    pacing: &Pacing,
    server_unit: Duration,
) -> Result<Fetched, JobError> {
    fetch(
        client,
        cache,
        host,
        job,
        progress,
        cancel,
        pacing,
        Some(server_unit),
    )
    .await
}

/// The plain client of the buckets: no API key, no redirect followed, the app's
/// `User-Agent`. A signed address is a secret of its own, so nothing of the
/// server's client goes with it.
pub(crate) fn storage_client() -> Option<reqwest::Client> {
    reqwest::Client::builder()
        .redirect(Policy::none())
        .user_agent(format!("lk-transcoder/{}", crate::VERSION))
        .build()
        .ok()
}

#[allow(clippy::too_many_arguments)]
async fn fetch(
    client: &Client,
    cache: &Cache,
    host: &dyn Host,
    job: &Job,
    progress: &(dyn Fn(f32) + Sync),
    cancel: &CancellationToken,
    pacing: &Pacing,
    server_unit: Option<Duration>,
) -> Result<Fetched, JobError> {
    if cancel.is_cancelled() {
        return Err(JobError::Cancelled);
    }
    let object = job.asset.object_id;
    let size = job.asset.size;
    if let Some(path) = cache.get(object, size, SystemTime::now()) {
        progress(1.0);
        return Ok(Fetched {
            path,
            hash: Hash::NotWanted,
        });
    }
    let http =
        storage_client().ok_or_else(|| JobError::Download("the download cannot start".into()))?;

    let mut last = String::new();
    for attempt in 0..TRIES {
        if attempt > 0 {
            let wait = pacing.retry_unit * attempt;
            tokio::select! {
                () = cancel.cancelled() => return Err(JobError::Cancelled),
                () = tokio::time::sleep(wait) => {}
            }
        }
        match try_once(
            &http,
            client,
            cache,
            host,
            job,
            progress,
            cancel,
            pacing,
            server_unit,
        )
        .await
        {
            Ok(fetched) => return Ok(fetched),
            Err(Failed::End(error)) => {
                let _ = std::fs::remove_file(cache.part_path(object));
                return Err(error);
            }
            Err(Failed::Try(detail)) => {
                let _ = std::fs::remove_file(cache.part_path(object));
                last = detail;
            }
        }
    }
    Err(JobError::Download(last))
}

#[allow(clippy::too_many_arguments)]
async fn try_once(
    http: &reqwest::Client,
    client: &Client,
    cache: &Cache,
    host: &dyn Host,
    job: &Job,
    progress: &(dyn Fn(f32) + Sync),
    cancel: &CancellationToken,
    pacing: &Pacing,
    server_unit: Option<Duration>,
) -> Result<Fetched, Failed> {
    let object = job.asset.object_id;
    let size = job.asset.size;
    let cancelled = || Failed::End(JobError::Cancelled);

    let source = match server_unit {
        None => {
            let source = tokio::select! {
                () = cancel.cancelled() => return Err(cancelled()),
                source = client.source(job.id) => source,
            };
            source.map_err(|error| match error {
                ApiError::Unauthorized => Failed::End(JobError::Unauthorized),
                ApiError::Gone => Failed::End(JobError::Gone),
                ApiError::Refused { status, code } => {
                    Failed::End(Stopped::Refused { status, code }.into_error(JobError::Download))
                }
                ApiError::Unreadable => {
                    Failed::End(Stopped::Unreadable.into_error(JobError::Download))
                }
                ApiError::Unreachable(_) => failed("the server could not be reached"),
            })?
        }
        // A refusal of `source` does not fail the job on the server: it is a
        // download that failed, which the job reports.
        Some(unit) => patiently(cancel, unit, || client.source(job.id))
            .await
            .map_err(|stopped| Failed::End(stopped.into_error(JobError::Download)))?,
    };
    // The job's asset is what the cache is keyed on and the space was checked
    // for: when the server's answer names another object or size, nothing is
    // fetched and the try fails.
    if source.size != size || source.object_id != object {
        return Err(failed("the server's answers about the original disagree"));
    }
    // An original on a drive is read where it is: nothing is copied,
    // so nothing goes into the cache, and no space is needed for it.
    if let Some(drive) = &source.drive {
        let path = in_place(&drive.path, size, progress).await?;
        let hash = if source.hash_wanted {
            Hash::ToRead(path.clone())
        } else {
            Hash::NotWanted
        };
        return Ok(Fetched { path, hash });
    }

    // The download and the encode each need the original's size free.
    let needed = size.saturating_mul(2);
    let free = host
        .free_space(cache.dir())
        .map_err(|_| Failed::End(JobError::NoSpace("the free space cannot be read".into())))?;
    if free < needed {
        return Err(Failed::End(JobError::NoSpace(format!(
            "needs {needed} bytes free, has {free}"
        ))));
    }

    // The address is signed and secret: it goes over https only (http for the
    // machine itself, when the server is on it too).
    let address = source
        .url
        .as_deref()
        .and_then(|u| url::Url::parse(u).ok())
        .filter(|a| crate::code::signed_address_allowed(a, client.server()));
    let Some(address) = address else {
        return Err(failed("the storage's address is not secure"));
    };

    let part = cache.part_path(object);
    let hash = receive(
        http,
        address,
        &part,
        size,
        source.hash_wanted,
        progress,
        cancel,
        pacing.idle_limit,
    )
    .await?;
    let path = cache
        .keep(object, size, SystemTime::now())
        .map_err(|_| failed("the file cannot be kept"))?;
    progress(1.0);
    let hash = match hash {
        Some(hash) => Hash::Made(hash),
        None => Hash::NotWanted,
    };
    Ok(Fetched { path, hash })
}

/// One try of a whole download: the `GET` of `address`, its body written
/// into `dest` from its first byte and made to last on the disk, `size`
/// bytes exactly, given up when no byte comes for `idle`. With `hashing`,
/// the content hash of the bytes as they came. `dest` may be left behind:
/// the caller removes it.
#[allow(clippy::too_many_arguments)]
async fn receive(
    http: &reqwest::Client,
    address: url::Url,
    dest: &Path,
    size: u64,
    hashing: bool,
    progress: &(dyn Fn(f32) + Sync),
    cancel: &CancellationToken,
    idle: Duration,
) -> Result<Option<String>, Failed> {
    let cancelled = || Failed::End(JobError::Cancelled);
    let response = tokio::select! {
        () = cancel.cancelled() => return Err(cancelled()),
        r = tokio::time::timeout(idle, http.get(address).send()) => r,
    };
    let mut response = match response {
        Err(_) => return Err(failed(idle_detail())),
        Ok(Err(error)) => return Err(failed(transport(error))),
        Ok(Ok(response)) => response,
    };
    if !response.status().is_success() {
        return Err(failed(format!(
            "the storage answered {}",
            response.status().as_u16()
        )));
    }

    let mut file = tokio::fs::File::create(dest)
        .await
        .map_err(|_| failed("the file cannot be written"))?;
    let mut received: u64 = 0;
    // Each try writes the file from its first byte, so each starts a hash.
    let mut hash = hashing.then(ContentHash::new);
    loop {
        let chunk = tokio::select! {
            () = cancel.cancelled() => return Err(cancelled()),
            c = tokio::time::timeout(idle, response.chunk()) => c,
        };
        match chunk {
            Err(_) => return Err(failed(idle_detail())),
            Ok(Err(_)) => {
                return Err(failed(format!(
                    "the download stopped after {received} of {size} bytes"
                )));
            }
            Ok(Ok(None)) => break,
            Ok(Ok(Some(chunk))) => {
                received += chunk.len() as u64;
                if received > size {
                    return Err(failed(format!("the storage sent more than {size} bytes")));
                }
                file.write_all(&chunk)
                    .await
                    .map_err(|_| failed("the file cannot be written"))?;
                if let Some(hash) = &mut hash {
                    hash.update(&chunk);
                }
                progress(received as f32 / size.max(1) as f32);
            }
        }
    }
    file.flush()
        .await
        .map_err(|_| failed("the file cannot be written"))?;
    // All of it on the disk before the file is used.
    file.sync_all()
        .await
        .map_err(|_| failed("the file cannot be written"))?;
    drop(file);
    if received != size {
        return Err(failed(format!(
            "the download stopped after {received} of {size} bytes"
        )));
    }
    Ok(hash.map(ContentHash::finish))
}

/// Where a picture job finds its original.
pub(crate) enum Located {
    /// In the download cache, put there by an earlier job.
    Cached(PathBuf),
    /// On a drive, read where it is.
    Drive(PathBuf),
    /// At its signed address, which `signed_address_allowed` took;
    /// `hash_wanted`: the server wants its content hash.
    Address { url: url::Url, hash_wanted: bool },
}

/// The address is a secret of its own, so it never prints.
impl std::fmt::Debug for Located {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Located::Cached(path) => f.debug_tuple("Cached").field(path).finish(),
            Located::Drive(path) => f.debug_tuple("Drive").field(path).finish(),
            Located::Address { hash_wanted, .. } => f
                .debug_struct("Address")
                .field("url", &"<redacted>")
                .field("hash_wanted", hash_wanted)
                .finish(),
        }
    }
}

/// Where the job's original is, without fetching a byte of it: the cache
/// when it holds it (`source` is then not asked), else what `source`
/// answers, asked patiently (see `job::patiently`). The answer must name the
/// job's object and size; an original on a drive must be there with that
/// size (`in_place`, tried three times as a download is), and an address must be one the app may use
/// (`signed_address_allowed`). Each refusal is a `Download` failure.
pub(crate) async fn locate_original(
    client: &Client,
    cache: &Cache,
    job: &Job,
    cancel: &CancellationToken,
    server_unit: Duration,
    pacing: &Pacing,
) -> Result<Located, JobError> {
    if cancel.is_cancelled() {
        return Err(JobError::Cancelled);
    }
    let object = job.asset.object_id;
    let size = job.asset.size;
    if let Some(path) = cache.get(object, size, SystemTime::now()) {
        return Ok(Located::Cached(path));
    }
    ask_source(client, job, cancel, server_unit, pacing).await
}

/// What `source` answers of the job's original, checked as
/// `locate_original` says, the cache not looked at: for a whole download's
/// later tries, which each ask afresh rather than use an address that may
/// have expired.
pub(crate) async fn ask_source(
    client: &Client,
    job: &Job,
    cancel: &CancellationToken,
    server_unit: Duration,
    pacing: &Pacing,
) -> Result<Located, JobError> {
    if cancel.is_cancelled() {
        return Err(JobError::Cancelled);
    }
    let object = job.asset.object_id;
    let size = job.asset.size;
    let source = patiently(cancel, server_unit, || client.source(job.id))
        .await
        .map_err(|stopped| stopped.into_error(JobError::Download))?;
    if source.size != size || source.object_id != object {
        return Err(JobError::Download(
            "the server's answers about the original disagree".into(),
        ));
    }
    if let Some(drive) = &source.drive {
        // The same three tries and waits as an ordinary job's check of a
        // drive, so a share that drops for a second does not fail the job.
        let mut last = String::new();
        for attempt in 0..TRIES {
            if attempt > 0 {
                let wait = pacing.retry_unit * attempt;
                tokio::select! {
                    () = cancel.cancelled() => return Err(JobError::Cancelled),
                    () = tokio::time::sleep(wait) => {}
                }
            }
            match in_place(&drive.path, size, &|_| {}).await {
                Ok(path) => return Ok(Located::Drive(path)),
                Err(Failed::End(error)) => return Err(error),
                Err(Failed::Try(detail)) => last = detail,
            }
        }
        return Err(JobError::Download(last));
    }
    let address = source
        .url
        .as_deref()
        .and_then(|u| url::Url::parse(u).ok())
        .filter(|a| crate::code::signed_address_allowed(a, client.server()));
    match address {
        Some(url) => Ok(Located::Address {
            url,
            hash_wanted: source.hash_wanted,
        }),
        None => Err(JobError::Download(
            "the storage's address is not secure".into(),
        )),
    }
}

/// The whole original downloaded into `dest`, `size` bytes, with the
/// tries, waits and sentences of a download into the cache; with `hashing`,
/// its content hash made as it came. The first try reads `first`; each later
/// try reads the address `again` answers, asked afresh as a download into
/// the cache asks `source` on each try, so an address that expired is not
/// used twice. Nothing goes into the cache, and `dest` is removed when it
/// fails.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn download_into<Again, Asked>(
    first: url::Url,
    again: Again,
    dest: &Path,
    size: u64,
    hashing: bool,
    progress: &(dyn Fn(f32) + Sync),
    cancel: &CancellationToken,
    pacing: &Pacing,
) -> Result<Option<String>, JobError>
where
    Again: Fn() -> Asked,
    Asked: Future<Output = Result<url::Url, JobError>>,
{
    let http =
        storage_client().ok_or_else(|| JobError::Download("the download cannot start".into()))?;
    let mut last = String::new();
    let mut first = Some(first);
    for attempt in 0..TRIES {
        if attempt > 0 {
            let wait = pacing.retry_unit * attempt;
            tokio::select! {
                () = cancel.cancelled() => return Err(JobError::Cancelled),
                () = tokio::time::sleep(wait) => {}
            }
        }
        let url = match first.take() {
            Some(url) => url,
            None => again().await?,
        };
        let tried = receive(
            &http,
            url,
            dest,
            size,
            hashing,
            progress,
            cancel,
            pacing.idle_limit,
        )
        .await;
        match tried {
            Ok(hash) => {
                progress(1.0);
                return Ok(hash);
            }
            Err(Failed::End(error)) => {
                let _ = std::fs::remove_file(dest);
                return Err(error);
            }
            Err(Failed::Try(detail)) => {
                let _ = std::fs::remove_file(dest);
                last = detail;
            }
        }
    }
    Err(JobError::Download(last))
}

/// The original at `path` on a drive, when it is there with the size
/// the server knows. What Windows said goes into the detail: an unreadable
/// share is most often a login the session does not have. The path is the
/// store's, which the server gave.
async fn in_place(
    path: &str,
    size: u64,
    progress: &(dyn Fn(f32) + Sync),
) -> Result<PathBuf, Failed> {
    let path = PathBuf::from(path);
    still_in_place(&path, size).await.map_err(failed)?;
    progress(1.0);
    Ok(path)
}

/// Whether the original at `path` on a drive is there with `size` bytes and
/// can be opened, else what is wrong, in `in_place`'s words. The look runs
/// on a blocking thread: a share that just dropped can keep it waiting on
/// the system for tens of seconds, and no runtime worker waits with it.
pub(crate) async fn still_in_place(path: &Path, size: u64) -> Result<(), String> {
    let path = path.to_owned();
    tokio::task::spawn_blocking(move || still_in_place_now(&path, size))
        .await
        .unwrap_or_else(|_| Err("the original cannot be read on the drive".into()))
}

fn still_in_place_now(path: &Path, size: u64) -> Result<(), String> {
    let meta = std::fs::metadata(path)
        .map_err(|error| format!("the original cannot be read on the drive: {error}"))?;
    if !meta.is_file() {
        return Err("the original on the drive is not a file".into());
    }
    if meta.len() != size {
        return Err(format!(
            "the original on the drive has {} bytes, not {size}",
            meta.len()
        ));
    }
    // Opened once, so that a share that lists the file but refuses to read
    // it fails here, not in the encoder.
    std::fs::File::open(path)
        .map_err(|error| format!("the original cannot be read on the drive: {error}"))?;
    Ok(())
}

pub(crate) fn idle_detail() -> String {
    "the storage sent no byte for too long".into()
}

/// What a failure to send says, with no address, no host and no cause's text.
pub(crate) fn transport(error: reqwest::Error) -> String {
    if store_out_of_reach(error.is_connect(), error.url()) {
        return OUT_OF_REACH.into();
    }
    let error = error.without_url();
    if error.is_connect() {
        "the storage could not be reached"
    } else if error.is_timeout() {
        "the storage did not answer in time"
    } else {
        "the request to the storage failed"
    }
    .into()
}

/// The error of a `GET` to `host` on a port of this machine where nothing
/// listens: a real refused connection, with no DNS and no network.
#[cfg(test)]
pub(crate) async fn refused(scheme: &str, host: &str) -> reqwest::Error {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    drop(listener);
    reqwest::Client::builder()
        .no_proxy()
        .resolve(host, address)
        .build()
        .unwrap()
        .get(format!(
            "{scheme}://{host}:{}/o?sig=SECRET_SIG",
            address.port()
        ))
        .send()
        .await
        .unwrap_err()
}

#[cfg(test)]
mod tests {
    use super::{Located, refused, transport};

    #[test]
    fn a_located_address_prints_without_its_signature() {
        let located = Located::Address {
            url: url::Url::parse("https://bucket.example/o?sig=SECRET_SIG").unwrap(),
            hash_wanted: true,
        };
        let printed = format!("{located:?}");
        assert!(!printed.contains("SECRET_SIG"), "{printed}");
        assert!(!printed.contains("bucket.example"), "{printed}");
        assert!(printed.contains("hash_wanted: true"), "{printed}");
    }

    #[tokio::test]
    async fn a_store_on_a_tailnet_that_cannot_be_connected_to_is_said_so() {
        let host = "owlee-nas.osiris-pantone.ts.net";
        let said = transport(refused("https", host).await);
        assert_eq!(said, "the store is not reachable from this network.");
        let said = transport(refused("http", host).await);
        assert_eq!(said, "the storage could not be reached");
        let said = transport(refused("https", "x.r2.cloudflarestorage.com").await);
        assert_eq!(said, "the storage could not be reached");
    }
}
