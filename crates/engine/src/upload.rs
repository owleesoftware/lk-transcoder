//! The upload of a result to its signed address, whole or in parts, and the
//! server told it is there.
//!
//! As for the download, an address is a secret of a bucket, not of the server:
//! each `PUT` goes through the plain storage client, without the API key, and
//! no error, detail or log line ever holds an address or its host. The file is
//! streamed from the disk, each part read from its offset.

use std::collections::HashMap;
use std::io::SeekFrom;
use std::path::Path;

use reqwest::StatusCode;
use reqwest::header::{CONTENT_LENGTH, ETAG};
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use tokio_util::io::ReaderStream;
use tokio_util::sync::CancellationToken;
use url::Url;
use uuid::Uuid;

use crate::api::{Client, Output, SentPart, UploadPlan};
use crate::download::storage_client;
use crate::error::JobError;
use crate::image::Made;
use crate::job::{Stopped, Waits, patiently};

const TRIES: u32 = 3;
/// The most part numbers one `parts` call may ask for.
const PARTS_A_CALL: usize = 100;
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

/// `send_result_with` with the waits of the app.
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
        storage_client().ok_or_else(|| JobError::Upload("The upload cannot start".into()))?;
    let sender = Sender {
        http: &http,
        file: &made.path,
        cancel,
        waits,
    };
    let sent = match &plan.url {
        Some(url) => {
            let headers = plan.headers.clone().unwrap_or_default();
            sender
                .put(url, &headers, 0, made.size, Answer::Whole)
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
/// the end, one part at a time, the addresses asked a hundred at most a call.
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
            "The upload plan does not fit the result".into(),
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
                    "The server gave no address for a part".into(),
                ));
            };
            let start = u64::from(number - 1) * part_bytes;
            let len = part_bytes.min(size - start);
            let etag = sender
                .put(&url, &HashMap::new(), start, len, Answer::Part)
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
    file: &'a Path,
    cancel: &'a CancellationToken,
    waits: &'a Waits,
}

impl Sender<'_> {
    /// Sends `len` bytes of the file from `start`, three tries a second times the
    /// try apart. Answers the part's `ETag` (`None` for a whole upload).
    async fn put(
        &self,
        url: &str,
        headers: &HashMap<String, String>,
        start: u64,
        len: u64,
        answer: Answer,
    ) -> Result<Option<String>, JobError> {
        let mut last = String::new();
        for attempt in 0..TRIES {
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
                tried = self.try_once(url, headers, start, len, answer) => tried,
            };
            match tried {
                Ok(etag) => return Ok(etag),
                Err(detail) => last = detail,
            }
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
    ) -> Result<Option<String>, String> {
        // The address is signed and secret: it goes over https only (http for the machine itself).
        let Some(address) = Url::parse(url).ok().filter(crate::code::is_secure) else {
            return Err("The storage's address is not secure".into());
        };
        let mut file = tokio::fs::File::open(self.file)
            .await
            .map_err(|_| "The result cannot be read".to_owned())?;
        file.seek(SeekFrom::Start(start))
            .await
            .map_err(|_| "The result cannot be read".to_owned())?;
        let body = reqwest::Body::wrap_stream(ReaderStream::new(file.take(len)));
        let mut request = self.http.put(address);
        for (name, value) in headers {
            request = request.header(name.as_str(), value.as_str());
        }
        let response = request
            .header(CONTENT_LENGTH, len)
            .body(body)
            .send()
            .await
            .map_err(transport)?;
        let status = response.status();
        let sent = matches!(status, StatusCode::OK | StatusCode::CREATED)
            || (matches!(answer, Answer::Whole) && status == StatusCode::PRECONDITION_FAILED);
        if !sent {
            return Err(format!("The storage answered {}", status.as_u16()));
        }
        match answer {
            Answer::Whole => Ok(None),
            Answer::Part => match response.headers().get(ETAG).map(|v| v.to_str()) {
                Some(Ok(etag)) if !etag.is_empty() => Ok(Some(etag.to_owned())),
                _ => Err("The storage answered with no ETag".into()),
            },
        }
    }
}

/// What a failure to send says, with no address, no host and no cause's text.
fn transport(error: reqwest::Error) -> String {
    let error = error.without_url();
    if error.is_connect() {
        "The storage could not be reached"
    } else if error.is_timeout() {
        "The storage did not answer in time"
    } else {
        "The upload stopped"
    }
    .into()
}

/// A refusal of `parts` or `done` is an upload that failed: its code says why.
fn upload_error(stopped: Stopped) -> JobError {
    match stopped {
        Stopped::Refused { code, .. } if !code.is_empty() => JobError::Upload(code),
        Stopped::Refused { status, .. } => {
            JobError::Upload(format!("The server answered {status}"))
        }
        other => other.into(),
    }
}
