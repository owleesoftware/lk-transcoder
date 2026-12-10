//! An original read a few bytes at a time, never whole: in place on a drive,
//! or by `Range` requests on its signed address. Nothing goes into the
//! download cache.
//!
//! The address is a secret: as in `download.rs`, the `GET`s go through the
//! storage's plain client, and no error or detail ever holds the address or
//! its host.

use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use reqwest::StatusCode;
use reqwest::header::RANGE;
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::download::{Pacing, idle_detail, storage_client, transport};
use crate::error::JobError;

/// Small reads of an address are served from blocks of this many bytes,
/// aligned on it and each fetched once.
pub const BLOCK: u64 = 64 * 1024;

/// A read that runs past the end of the file: what the file says points
/// beyond it.
pub const PAST_END: &str = "the file ends before what it points to";

const TRIES: u32 = 3;

pub struct Reader {
    size: u64,
    from: Origin,
    /// The calls of `read`, for a test to bound a walk's work.
    reads: AtomicU64,
}

enum Origin {
    File(PathBuf),
    Address(Box<Address>),
}

struct Address {
    url: Url,
    http: reqwest::Client,
    pacing: Pacing,
    cancel: CancellationToken,
    /// The blocks fetched, by index, kept for the life of the reader.
    blocks: tokio::sync::Mutex<HashMap<u64, Arc<[u8]>>>,
}

/// How one try ended when it did not give the bytes.
enum Failed {
    /// The read ends with this at once.
    End(JobError),
    /// This try failed, with what to say if it was the last.
    Try(String),
}

impl Reader {
    /// The original at `path` on a drive, of `size` bytes, read where it is.
    pub fn file(path: PathBuf, size: u64) -> Reader {
        Reader {
            size,
            from: Origin::File(path),
            reads: AtomicU64::new(0),
        }
    }

    /// The original at its signed address, of `size` bytes, read by ranges.
    pub fn address(
        url: Url,
        size: u64,
        pacing: Pacing,
        cancel: CancellationToken,
    ) -> Result<Reader, JobError> {
        let http = storage_client()
            .ok_or_else(|| JobError::Download("the download cannot start".into()))?;
        Ok(Reader {
            size,
            from: Origin::Address(Box::new(Address {
                url,
                http,
                pacing,
                cancel,
                blocks: tokio::sync::Mutex::new(HashMap::new()),
            })),
            reads: AtomicU64::new(0),
        })
    }

    pub fn size(&self) -> u64 {
        self.size
    }

    /// How many times `read` was called.
    pub fn reads(&self) -> u64 {
        self.reads.load(Ordering::Relaxed)
    }

    /// The `len` bytes at `offset`.
    pub async fn read(&self, offset: u64, len: u64) -> Result<Vec<u8>, JobError> {
        self.reads.fetch_add(1, Ordering::Relaxed);
        let end = offset
            .checked_add(len)
            .filter(|end| *end <= self.size)
            .ok_or_else(|| JobError::Unsupported(PAST_END.into()))?;
        if len == 0 {
            return Ok(Vec::new());
        }
        match &self.from {
            Origin::File(path) => read_file(path.clone(), offset, len).await,
            Origin::Address(address) => {
                let Address {
                    url,
                    http,
                    pacing,
                    cancel,
                    blocks,
                } = address.as_ref();
                if cancel.is_cancelled() {
                    return Err(JobError::Cancelled);
                }
                let fetch = |first: u64, last: u64| {
                    fetch_range(http, url.clone(), first, last, pacing, cancel)
                };
                if len > BLOCK {
                    return fetch(offset, end - 1).await;
                }
                // One block, or two when the read crosses a boundary; the
                // lock is held across the fetch, so no block is fetched twice.
                let mut kept = blocks.lock().await;
                let mut bytes = Vec::with_capacity(len as usize);
                for index in offset / BLOCK..=(end - 1) / BLOCK {
                    let start = index * BLOCK;
                    let block = match kept.get(&index) {
                        Some(block) => block.clone(),
                        None => {
                            let last = (start + BLOCK).min(self.size) - 1;
                            let block: Arc<[u8]> = fetch(start, last).await?.into();
                            kept.insert(index, block.clone());
                            block
                        }
                    };
                    let from = offset.max(start) - start;
                    let to = end.min(start + block.len() as u64) - start;
                    bytes.extend_from_slice(&block[from as usize..to as usize]);
                }
                Ok(bytes)
            }
        }
    }
}

/// A seek and a read on a thread that may wait: a network share can be slow.
/// What the system said goes into the detail, as for `in_place` in
/// `download.rs`.
async fn read_file(path: PathBuf, offset: u64, len: u64) -> Result<Vec<u8>, JobError> {
    let unreadable =
        |error: std::io::Error| format!("the original cannot be read on the drive: {error}");
    tokio::task::spawn_blocking(move || {
        let mut file = std::fs::File::open(&path).map_err(unreadable)?;
        file.seek(SeekFrom::Start(offset)).map_err(unreadable)?;
        let mut bytes = vec![0; len as usize];
        file.read_exact(&mut bytes).map_err(unreadable)?;
        Ok(bytes)
    })
    .await
    .map_err(|_| JobError::Download("the original cannot be read on the drive".into()))?
    .map_err(JobError::Download)
}

/// The bytes `first` to `last` of the address, in up to three tries.
async fn fetch_range(
    http: &reqwest::Client,
    url: Url,
    first: u64,
    last: u64,
    pacing: &Pacing,
    cancel: &CancellationToken,
) -> Result<Vec<u8>, JobError> {
    let mut detail = String::new();
    for attempt in 0..TRIES {
        if attempt > 0 {
            let wait = pacing.retry_unit * attempt;
            tokio::select! {
                () = cancel.cancelled() => return Err(JobError::Cancelled),
                () = tokio::time::sleep(wait) => {}
            }
        }
        match try_range(http, url.clone(), first, last, pacing, cancel).await {
            Ok(bytes) => return Ok(bytes),
            Err(Failed::End(error)) => return Err(error),
            Err(Failed::Try(said)) => detail = said,
        }
    }
    Err(JobError::Download(detail))
}

async fn try_range(
    http: &reqwest::Client,
    url: Url,
    first: u64,
    last: u64,
    pacing: &Pacing,
    cancel: &CancellationToken,
) -> Result<Vec<u8>, Failed> {
    let cancelled = || Failed::End(JobError::Cancelled);
    let wanted = last - first + 1;
    let idle = pacing.idle_limit;
    let request = http
        .get(url)
        .header(RANGE, format!("bytes={first}-{last}"))
        .send();
    let response = tokio::select! {
        () = cancel.cancelled() => return Err(cancelled()),
        r = tokio::time::timeout(idle, request) => r,
    };
    let mut response = match response {
        Err(_) => return Err(Failed::Try(idle_detail())),
        Ok(Err(error)) => return Err(Failed::Try(transport(error))),
        Ok(Ok(response)) => response,
    };
    match response.status() {
        StatusCode::PARTIAL_CONTENT => {}
        // Every byte of the original would follow: that is the download this
        // reader is there to avoid.
        StatusCode::OK => {
            return Err(Failed::End(JobError::Download(
                "the storage does not answer ranges".into(),
            )));
        }
        status => {
            return Err(Failed::Try(format!(
                "the storage answered {}",
                status.as_u16()
            )));
        }
    }

    let mut bytes = Vec::with_capacity(wanted as usize);
    loop {
        let chunk = tokio::select! {
            () = cancel.cancelled() => return Err(cancelled()),
            c = tokio::time::timeout(idle, response.chunk()) => c,
        };
        match chunk {
            Err(_) => return Err(Failed::Try(idle_detail())),
            Ok(Err(_)) => {
                return Err(Failed::Try(format!(
                    "the download stopped after {} of {wanted} bytes",
                    bytes.len()
                )));
            }
            Ok(Ok(None)) => break,
            Ok(Ok(Some(chunk))) => {
                if bytes.len() as u64 + chunk.len() as u64 > wanted {
                    return Err(Failed::Try(format!(
                        "the storage sent more than {wanted} bytes"
                    )));
                }
                bytes.extend_from_slice(&chunk);
            }
        }
    }
    if bytes.len() as u64 != wanted {
        return Err(Failed::Try(format!(
            "the download stopped after {} of {wanted} bytes",
            bytes.len()
        )));
    }
    Ok(bytes)
}
