//! The upload of a result to its signed address, whole or in parts, and the
//! server told it is there.
//!
//! As for the download, an address is a secret of a bucket, not of the server:
//! each `PUT` goes through the plain storage client, without the API key, and
//! no error, detail or log line ever holds an address or its host. The file is
//! streamed from the disk, each part read from its offset. A try is given up
//! when nothing moves for the download's idle limit.

use std::collections::HashMap;
use std::io::SeekFrom;
use std::path::Path;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use reqwest::StatusCode;
use reqwest::header::{CONTENT_LENGTH, ETAG};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncSeekExt, ReadBuf};
use tokio_util::io::ReaderStream;
use tokio_util::sync::CancellationToken;
use url::Url;
use uuid::Uuid;

use crate::api::{Client, Output, SentPart, UploadPlan};
use crate::code::store_out_of_reach;
use crate::download::{OUT_OF_REACH, storage_client};
use crate::error::JobError;
use crate::image::Made;
use crate::job::{Stopped, Waits, patiently};

const TRIES: u32 = 3;
/// How many part numbers one `parts` call asks for. The server signs each
/// address for an hour, so they are asked as they are needed: ten parts
/// ahead on an uplink too slow to send a hundred within the hour.
const PARTS_A_CALL: usize = 10;
/// The codes with which the server fails the job itself when `output` cannot
/// reserve the result: the app reports nothing more.
const FAILED_BY_THE_SERVER: [&str; 4] = [
    "quota_exceeded",
    "location_full",
    "location_disabled",
    "object_too_large",
];
/// The share of the upload's progress given to the bytes: the rest is `done`'s.
const BYTES_SHARE: f32 = 0.99;

pub async fn send_result(
    client: &Client,
    job: Uuid,
    made: &Made,
    progress: &(dyn Fn(f32) + Sync),
    cancel: &CancellationToken,
) -> Result<(), JobError> {
    send_result_with(client, job, made, progress, cancel, &Waits::default()).await
}

/// Reserves the result with `output`, sends its bytes as the plan says, and
/// confirms with `done`. `progress` reaches 1.0 only once `done` succeeded.
pub async fn send_result_with(
    client: &Client,
    job: Uuid,
    made: &Made,
    progress: &(dyn Fn(f32) + Sync),
    cancel: &CancellationToken,
    waits: &Waits,
) -> Result<(), JobError> {
    let out = Output {
        size: made.size,
        content_type: made.content_type.to_owned(),
        width: made.width,
        height: made.height,
    };
    let plan = patiently(cancel, waits.server_unit, || client.output(job, &out))
        .await
        .map_err(|stopped| match stopped {
            Stopped::Refused { code, .. } if FAILED_BY_THE_SERVER.contains(&code.as_str()) => {
                JobError::Refused(code)
            }
            other => upload_error(other),
        })?;

    let http =
        storage_client().ok_or_else(|| JobError::Upload("the upload cannot start".into()))?;
    let sender = Sender {
        http: &http,
        server: client.server(),
        file: &made.path,
        cancel,
        waits,
    };
    let sent = match &plan.url {
        Some(url) => {
            let headers = plan.headers.clone().unwrap_or_default();
            sender
                .put(url, &headers, 0, made.size, Answer::Whole, None::<&NoAgain>)
                .await?;
            progress(BYTES_SHARE);
            Vec::new()
        }
        None => send_parts(client, job, made.size, &plan, &sender, progress).await?,
    };

    // A `done` whose answer was lost (no answer, then asked again) finds the
    // job no longer running, because the first one stored the variant: the
    // server answers 404, which is `Gone`, and the job ends as cancelled with
    // no report.
    patiently(cancel, waits.server_unit, || client.done(job, &sent))
        .await
        .map_err(upload_error)?;
    progress(1.0);
    Ok(())
}

/// Sends part `n` as the bytes from `(n − 1) × partBytes` to `n × partBytes` or
/// the end, one part at a time, the addresses asked ten a call. A part whose
/// address the bucket answers with 403 (expired) has it asked again, once.
async fn send_parts(
    client: &Client,
    job: Uuid,
    size: u64,
    plan: &UploadPlan,
    sender: &Sender<'_>,
    progress: &(dyn Fn(f32) + Sync),
) -> Result<Vec<SentPart>, JobError> {
    let part_bytes = plan.part_bytes;
    let parts = u64::from(plan.parts);
    // Every part holds at least one byte, and the parts hold the whole file.
    let fits = part_bytes > 0
        && parts > 0
        && (parts - 1)
            .checked_mul(part_bytes)
            .is_some_and(|b| b < size)
        && parts.checked_mul(part_bytes).is_some_and(|b| b >= size);
    if !fits {
        return Err(JobError::Upload(
            "the upload plan does not fit the result".into(),
        ));
    }
    let numbers: Vec<u32> = (1..=plan.parts).collect();
    let mut sent = Vec::with_capacity(numbers.len());
    for batch in numbers.chunks(PARTS_A_CALL) {
        let addresses = patiently(sender.cancel, sender.waits.server_unit, || {
            client.parts(job, batch)
        })
        .await
        .map_err(upload_error)?;
        let mut addresses: HashMap<u32, String> =
            addresses.into_iter().map(|a| (a.number, a.url)).collect();
        for &number in batch {
            let Some(url) = addresses.remove(&number) else {
                return Err(JobError::Upload(
                    "the server gave no address for a part".into(),
                ));
            };
            let start = u64::from(number - 1) * part_bytes;
            let len = part_bytes.min(size - start);
            let again = || async move { address_again(client, job, number, sender).await };
            let etag = sender
                .put(
                    &url,
                    &HashMap::new(),
                    start,
                    len,
                    Answer::Part,
                    Some(&again),
                )
                .await?;
            sent.push(SentPart {
                number,
                etag: etag.unwrap_or_default(),
            });
            progress(BYTES_SHARE * (start + len) as f32 / size.max(1) as f32);
        }
    }
    Ok(sent)
}

/// Part `number`'s address asked again, as secret as the first.
async fn address_again(
    client: &Client,
    job: Uuid,
    number: u32,
    sender: &Sender<'_>,
) -> Result<String, JobError> {
    let numbers = [number];
    let addresses = patiently(sender.cancel, sender.waits.server_unit, || {
        client.parts(job, &numbers)
    })
    .await
    .map_err(upload_error)?;
    addresses
        .into_iter()
        .find(|a| a.number == number)
        .map(|a| a.url)
        .ok_or_else(|| JobError::Upload("the server gave no address for a part".into()))
}

/// The `again` of a whole upload, which has no other address to ask for.
type NoAgain = fn() -> std::future::Ready<Result<String, JobError>>;

/// What a `PUT` must be answered with to be sent.
#[derive(Clone, Copy)]
enum Answer {
    /// 200 or 201, or 412: the bytes are already there.
    Whole,
    /// 200 or 201 with an `ETag`, kept as the bucket wrote it.
    Part,
}

struct Sender<'a> {
    http: &'a reqwest::Client,
    /// The paired server's address, which decides whether plain http is allowed.
    server: &'a Url,
    file: &'a Path,
    cancel: &'a CancellationToken,
    waits: &'a Waits,
}

impl Sender<'_> {
    /// Sends `len` bytes of the file from `start`, three tries a second times the
    /// try apart. Answers the part's `ETag` (`None` for a whole upload). With
    /// `again`, the first 403 asks for a new address, once, and the try is
    /// made again on it at once, before any try counts.
    async fn put<F, Fut>(
        &self,
        url: &str,
        headers: &HashMap<String, String>,
        start: u64,
        len: u64,
        answer: Answer,
        again: Option<&F>,
    ) -> Result<Option<String>, JobError>
    where
        F: Fn() -> Fut,
        Fut: Future<Output = Result<String, JobError>>,
    {
        let mut url = url.to_owned();
        let mut asked_again = false;
        let mut last = String::new();
        let mut attempt = 0;
        while attempt < TRIES {
            if attempt > 0 {
                let wait = self.waits.transfer.retry_unit * attempt;
                tokio::select! {
                    biased;
                    () = self.cancel.cancelled() => return Err(JobError::Cancelled),
                    () = tokio::time::sleep(wait) => {}
                }
            }
            let tried = tokio::select! {
                biased;
                () = self.cancel.cancelled() => return Err(JobError::Cancelled),
                tried = self.try_once(&url, headers, start, len, answer) => tried,
            };
            match tried {
                Ok(etag) => return Ok(etag),
                Err(miss) => {
                    if let Some(again) = again
                        && miss.forbidden
                        && !asked_again
                    {
                        asked_again = true;
                        url = tokio::select! {
                            biased;
                            () = self.cancel.cancelled() => return Err(JobError::Cancelled),
                            url = again() => url?,
                        };
                        continue;
                    }
                    last = miss.detail;
                }
            }
            attempt += 1;
        }
        Err(JobError::Upload(last))
    }

    async fn try_once(
        &self,
        url: &str,
        headers: &HashMap<String, String>,
        start: u64,
        len: u64,
        answer: Answer,
    ) -> Result<Option<String>, Miss> {
        // The address is signed and secret: it goes over https only (http for
        // the machine itself, when the server is on it too).
        let Some(address) = Url::parse(url)
            .ok()
            .filter(|a| crate::code::signed_address_allowed(a, self.server))
        else {
            return Err(Miss::from("the storage's address is not secure"));
        };
        let mut file = tokio::fs::File::open(self.file)
            .await
            .map_err(|_| Miss::from("the result cannot be read"))?;
        file.seek(SeekFrom::Start(start))
            .await
            .map_err(|_| Miss::from("the result cannot be read"))?;
        let moved = Arc::new(Mutex::new(Instant::now()));
        let watched = Watched {
            inner: file.take(len),
            moved: moved.clone(),
        };
        let body = reqwest::Body::wrap_stream(ReaderStream::new(watched));
        let mut request = self.http.put(address);
        for (name, value) in headers {
            request = request.header(name.as_str(), value.as_str());
        }
        let send = request.header(CONTENT_LENGTH, len).body(body).send();
        let response = tokio::select! {
            response = send => response.map_err(|e| Miss::from(transport(e)))?,
            () = stalled(&moved, self.waits.transfer.idle_limit) => {
                return Err(Miss::from(NO_ANSWER_IN_TIME));
            }
        };
        let status = response.status();
        let sent = matches!(status, StatusCode::OK | StatusCode::CREATED)
            || (matches!(answer, Answer::Whole) && status == StatusCode::PRECONDITION_FAILED);
        if !sent {
            return Err(Miss {
                detail: format!("the storage answered {}", status.as_u16()),
                forbidden: status == StatusCode::FORBIDDEN,
            });
        }
        match answer {
            Answer::Whole => Ok(None),
            Answer::Part => match response.headers().get(ETAG).map(|v| v.to_str()) {
                Some(Ok(etag)) if !etag.is_empty() => Ok(Some(etag.to_owned())),
                _ => Err(Miss::from("the storage answered with no ETag")),
            },
        }
    }
}

/// A try that did not send: what it says, with no address, and whether the
/// bucket answered 403, as it does an address past its hour.
struct Miss {
    detail: String,
    forbidden: bool,
}

impl<T: Into<String>> From<T> for Miss {
    fn from(detail: T) -> Miss {
        Miss {
            detail: detail.into(),
            forbidden: false,
        }
    }
}

const NO_ANSWER_IN_TIME: &str = "the storage did not answer in time";

/// The file's bytes of one try, which mark the time each time the body's stream
/// takes some: a bucket that reads keeps the try alive.
struct Watched<R> {
    inner: R,
    moved: Arc<Mutex<Instant>>,
}

impl<R: AsyncRead + Unpin> AsyncRead for Watched<R> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        let before = buf.filled().len();
        let polled = Pin::new(&mut self.inner).poll_read(cx, buf);
        if buf.filled().len() > before {
            *self.moved.lock().unwrap_or_else(|e| e.into_inner()) = Instant::now();
        }
        polled
    }
}

/// Ends once nothing moved for `idle`: no chunk taken by the body's stream since
/// the last one (or since the request started), and no answer. There is no
/// limit on the whole request, so an upload that keeps moving is never cut.
async fn stalled(moved: &Mutex<Instant>, idle: Duration) {
    loop {
        let deadline = *moved.lock().unwrap_or_else(|e| e.into_inner()) + idle;
        if Instant::now() >= deadline {
            return;
        }
        tokio::time::sleep_until(deadline.into()).await;
    }
}

/// What a failure to send says, with no address, no host and no cause's text.
fn transport(error: reqwest::Error) -> String {
    if store_out_of_reach(error.is_connect(), error.url()) {
        return OUT_OF_REACH.into();
    }
    let error = error.without_url();
    if error.is_connect() {
        "the storage could not be reached"
    } else if error.is_timeout() {
        NO_ANSWER_IN_TIME
    } else {
        "the upload stopped"
    }
    .into()
}

/// A refusal of `parts` or `done`, or of `output` for a reason the server did
/// not fail the job with, is an upload that failed: its code says why.
fn upload_error(stopped: Stopped) -> JobError {
    stopped.into_error(JobError::Upload)
}

#[cfg(test)]
mod tests {
    use super::transport;
    use crate::download::refused;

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
