//! The client of the server's device routes under `/library/transcoder/`.

use std::collections::HashMap;
use std::fmt;
use std::time::Duration;

use reqwest::StatusCode;
use reqwest::redirect::Policy;
use serde::{Deserialize, Serialize};
use url::Url;
use uuid::Uuid;

use crate::code::PairingCode;

const REQUEST_LIMIT: Duration = Duration::from_secs(15);
/// The server cuts a failure's detail to this many characters.
const DETAIL_CHARS: usize = 200;

#[derive(Debug, thiserror::Error)]
pub enum ApiError {
    /// 401: the key is wrong, revoked, or its owner's standing is too low.
    #[error("the server does not accept the key")]
    Unauthorized,
    /// The answer 404. On a job route the job is no longer running for this app:
    /// cancelled, put back, removed or finished. Finished includes a `done` made
    /// again after its first answer was lost, since that first one stored the
    /// variant. On `source` it can also mean that the original is not stored. A
    /// `done` whose bytes are not there is not this: it is 409 `not_uploaded`, a
    /// `Refused`. On `pair` and `check_in` the server never answers 404, so there
    /// it means a wrong address or something in between.
    #[error("the job is no longer this app's")]
    Gone,
    /// Any other 4xx (408 and 429 land here too: this type does not retry them) and
    /// a redirect, which is never followed. `code` is the answer's "error" when it is
    /// at most 64 characters of `[a-z0-9_]`, otherwise empty.
    #[error("the server refused the request ({status}, {code})")]
    Refused { status: u16, code: String },
    /// No answer, a timeout, a 5xx, or an answer cut short. The text says
    /// what happened and never holds the key or an address.
    #[error("the server cannot be reached: {0}")]
    Unreachable(String),
    /// A 2xx whose body is not the answer the route gives. Never asked again:
    /// the server did what was asked, and asking again (`output` reserves an
    /// object each time) would not mend it. The text holds nothing of the body.
    #[error("the server's answer cannot be read")]
    Unreadable,
}

impl ApiError {
    /// The server's refusal of a check-in from an app below its minimum
    /// version: 426 `update_required`. Any other refusal is not.
    pub fn is_update_required(&self) -> bool {
        matches!(self, ApiError::Refused { status: 426, code } if code == "update_required")
    }
}

/// What the app keeps after pairing. `Debug` writes the key as `***`.
#[derive(Clone)]
pub struct Credentials {
    pub server: Url,
    pub key: String,
    /// The username the key was made for: shown, never sent.
    pub account: String,
}

impl fmt::Debug for Credentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Credentials")
            .field("server", &self.server.as_str())
            .field("key", &"***")
            .field("account", &self.account)
            .finish()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Kind {
    #[serde(rename = "IMAGE")]
    Image,
    #[serde(rename = "VIDEO")]
    Video,
    /// A kind this version does not know: the job is failed as `unsupported_input`.
    #[serde(other)]
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ImageFormat {
    #[serde(rename = "JPEG")]
    Jpeg,
    #[serde(rename = "WEBP")]
    Webp,
    #[serde(rename = "AVIF")]
    Avif,
}

/// What a variant keeps of the source's metadata. `Keep` keeps everything;
/// `Strip` keeps a picture's colour profile only, written upright, and a
/// video's rotation only. Settings without it are `Keep`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Metadata {
    #[default]
    #[serde(rename = "KEEP")]
    Keep,
    #[serde(rename = "STRIP")]
    Strip,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageSettings {
    pub max_width: u32,
    pub max_height: u32,
    pub max_bytes: u64,
    pub format: ImageFormat,
    #[serde(default)]
    pub metadata: Metadata,
}

/// What kind of original a picture recipe applies to (`picture::source_of`).
/// A HEIC is an `Image`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SourceKind {
    #[serde(rename = "IMAGE")]
    Image,
    #[serde(rename = "RAW")]
    Raw,
    #[serde(rename = "VIDEO")]
    Video,
}

/// Which frame of a video a picture is made from: `Middle` is at half its length.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Frame {
    #[serde(rename = "MIDDLE")]
    Middle,
}

/// The settings of a picture recipe (`THUMB`, `PREVIEW`, `SCRUB`): an image's
/// settings with the kinds of original it applies to, and for a video the
/// frame (`frame`) or the number of frames joined in one row (`frames`). Only
/// the system's recipes carry `sources`, so it is what tells a picture job.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PictureSettings {
    #[serde(flatten)]
    pub image: ImageSettings,
    pub sources: Vec<SourceKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame: Option<Frame>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frames: Option<std::num::NonZeroU32>,
}

impl PictureSettings {
    /// The frames a video's picture is made of: `frames`, else one.
    pub fn frame_count(&self) -> u32 {
        self.frames.map_or(1, std::num::NonZeroU32::get)
    }

    pub fn applies_to(&self, kind: SourceKind) -> bool {
        self.sources.contains(&kind)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Codec {
    #[serde(rename = "H264")]
    H264,
    #[serde(rename = "HEVC")]
    Hevc,
}

/// A video recipe's settings, as the server keeps them: `quality` is 1 to 100.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VideoSettings {
    pub max_width: u32,
    pub max_height: u32,
    pub codec: Codec,
    pub quality: u8,
    #[serde(default)]
    pub metadata: Metadata,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Asset {
    pub id: Uuid,
    pub name: String,
    pub size: u64,
    pub content_type: String,
    pub object_id: Uuid,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Job {
    pub id: Uuid,
    pub kind: Kind,
    pub recipe_name: String,
    pub settings: serde_json::Value,
    pub asset: Asset,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JobInHand {
    pub id: Uuid,
    pub progress: u8,
}

/// The server's `gpuEncoder` and `job` are fields without a default: they are
/// sent as `null` when there is none. `drives` is sent by the engine from
/// 0.4.0 on, always, empty when no drive is found: the server takes it as the
/// whole set found now. `None` leaves it out, as an app before 0.4.0 did,
/// and the server then keeps what it had.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckIn {
    pub app_version: String,
    pub gpu_encoder: Option<String>,
    pub paused: bool,
    pub job: Option<JobInHand>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drives: Option<Vec<FoundDrive>>,
}

/// A drive this app found, re-read just before the check-in: its folder's
/// marker is there and names the store. `proof` is the marker's secret, which
/// the server checks; `Debug` hides it.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FoundDrive {
    pub location_id: Uuid,
    pub path: String,
    pub proof: String,
}

impl fmt::Debug for FoundDrive {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FoundDrive")
            .field("location_id", &self.location_id)
            .field("path", &self.path)
            .field("proof", &"***")
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckInAnswer {
    pub name: String,
    pub cancelled: bool,
    pub job: Option<Job>,
    /// The drives of the library that have been claimed, for the app to look
    /// for. A server before 0.4.0's answers has none, and `null` is none.
    #[serde(default, deserialize_with = "null_is_empty")]
    pub drives: Vec<WantedDrive>,
}

/// A drive the server wants found: the store's location and its name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WantedDrive {
    pub location_id: Uuid,
    pub name: String,
}

fn null_is_empty<'de, D, T>(deserializer: D) -> Result<Vec<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Ok(Option::<Vec<T>>::deserialize(deserializer)?.unwrap_or_default())
}

/// What `pair` answers; the key is a secret, so `Debug` hides it.
#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Paired {
    pub key: String,
    pub account: String,
    pub transcoder: PairedTranscoder,
}

impl fmt::Debug for Paired {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Paired")
            .field("key", &"***")
            .field("account", &self.account)
            .field("transcoder", &self.transcoder)
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairedTranscoder {
    pub id: Uuid,
    pub name: String,
}

/// Only the host of a signed address is ever printed.
fn host_of(address: &str) -> String {
    Url::parse(address)
        .ok()
        .and_then(|u| u.host_str().map(str::to_owned))
        .unwrap_or_else(|| "***".to_owned())
}

/// Where to fetch the original: `url` is signed; an original kept on a
/// drive (local or network) has `drive` instead, its path, which the app
/// reads in place. `hash_wanted`: the asset has no content hash yet, and the
/// app sends it with `source_hash` (a server before it leaves it out: false).
#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Source {
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub drive: Option<DriveSource>,
    pub object_id: Uuid,
    pub size: u64,
    #[serde(default)]
    pub hash_wanted: bool,
}

/// An original on a drive: `\\nas\share\folder\<object id>`,
/// `D:\photos\<object id>` or `/Volumes/photos/<object id>`.
#[derive(Clone, Debug, Deserialize)]
pub struct DriveSource {
    pub path: String,
}

impl fmt::Debug for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Source")
            .field("host", &self.url.as_deref().map(host_of))
            .field("drive", &self.drive.is_some())
            .field("object_id", &self.object_id)
            .field("size", &self.size)
            .field("hash_wanted", &self.hash_wanted)
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Output {
    pub size: u64,
    pub content_type: String,
    pub width: u32,
    pub height: u32,
}

/// How to upload the result: `url` is signed; `headers` go with it. With no
/// `url` the upload is in `parts` parts of `part_bytes`, signed by `Client::parts`.
#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UploadPlan {
    pub url: Option<String>,
    pub headers: Option<HashMap<String, String>>,
    pub part_bytes: u64,
    pub parts: u32,
}

impl fmt::Debug for UploadPlan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UploadPlan")
            .field("host", &self.url.as_deref().map(host_of))
            .field("part_bytes", &self.part_bytes)
            .field("parts", &self.parts)
            .finish()
    }
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PartAddress {
    pub number: u32,
    pub url: String,
}

impl fmt::Debug for PartAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PartAddress")
            .field("number", &self.number)
            .field("host", &host_of(&self.url))
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SentPart {
    pub number: u32,
    pub etag: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    UnsupportedInput,
    EncoderError,
    DownloadFailed,
    UploadFailed,
    NoSpace,
}

fn http(limit: Duration) -> reqwest::Client {
    reqwest::Client::builder()
        .timeout(limit)
        .redirect(Policy::none())
        .user_agent(format!("lk-transcoder/{}", crate::VERSION))
        .build()
        .expect("the HTTP client can be built")
}

/// A failure to send, with no address and no detail of the cause.
fn unreachable(error: reqwest::Error) -> ApiError {
    let error = error.without_url();
    ApiError::Unreachable(
        if error.is_timeout() {
            "no answer within the limit"
        } else if error.is_connect() {
            "the connection failed"
        } else if error.is_decode() || error.is_body() {
            "the answer cannot be read"
        } else {
            "the request failed"
        }
        .to_owned(),
    )
}

/// The most of an error body that is read.
const ERROR_BODY_BYTES: usize = 64 * 1024;
/// The longest code kept.
const CODE_CHARS: usize = 64;

/// The answer's `"error"`, kept only when it is a short code of `[a-z0-9_]`:
/// anything else (a proxy's echo, a long text) is dropped, so it reaches no log.
async fn refusal_code(mut response: reqwest::Response) -> String {
    #[derive(Deserialize)]
    struct Refusal {
        error: String,
    }
    let mut body = Vec::new();
    while body.len() < ERROR_BODY_BYTES {
        match response.chunk().await {
            Ok(Some(chunk)) => body.extend_from_slice(&chunk),
            _ => break,
        }
    }
    if body.len() > ERROR_BODY_BYTES {
        return String::new();
    }
    match serde_json::from_slice::<Refusal>(&body) {
        Ok(r)
            if !r.error.is_empty()
                && r.error.len() <= CODE_CHARS
                && r.error
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_') =>
        {
            r.error
        }
        _ => String::new(),
    }
}

/// Reads a finished request: the body of a success, or the error its status means.
async fn answer(response: reqwest::Response) -> Result<reqwest::Response, ApiError> {
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    match status {
        StatusCode::UNAUTHORIZED => Err(ApiError::Unauthorized),
        StatusCode::NOT_FOUND => Err(ApiError::Gone),
        s if s.is_client_error() || s.is_redirection() => {
            let code = refusal_code(response).await;
            Err(ApiError::Refused {
                status: s.as_u16(),
                code,
            })
        }
        s => Err(ApiError::Unreachable(format!(
            "the server answered {}",
            s.as_u16()
        ))),
    }
}

async fn send<B: Serialize>(
    http: &reqwest::Client,
    server: &Url,
    route: &str,
    key: Option<&str>,
    secret: &str,
    body: &B,
) -> Result<reqwest::Response, ApiError> {
    let url = server
        .join(&format!("library/transcoder/{route}"))
        .map_err(|_| ApiError::Unreachable("the server's address cannot hold a route".into()))?;
    let mut request = http.post(url).json(body);
    if let Some(key) = key {
        request = request.bearer_auth(key);
    }
    let response = request.send().await.map_err(unreachable)?;
    answer(response).await.map_err(|e| match e {
        // A code that holds the call's secret (the key, or on `pair` the token), echoed by something in between, is dropped.
        ApiError::Refused { status, code } if !secret.is_empty() && code.contains(secret) => {
            ApiError::Refused {
                status,
                code: String::new(),
            }
        }
        e => e,
    })
}

async fn decode<T: serde::de::DeserializeOwned>(
    response: reqwest::Response,
) -> Result<T, ApiError> {
    // A body cut short is no answer; a whole body that is not the answer is unreadable.
    let body = response.bytes().await.map_err(unreachable)?;
    serde_json::from_slice(&body).map_err(|_| ApiError::Unreadable)
}

/// Redeems the code's token for an API key.
pub async fn pair(code: &PairingCode) -> Result<(Credentials, PairedTranscoder), ApiError> {
    let body = serde_json::json!({ "token": code.token });
    let response = send(
        &http(REQUEST_LIMIT),
        &code.server,
        "pair",
        None,
        &code.token,
        &body,
    )
    .await?;
    let paired: Paired = decode(response).await?;
    Ok((
        Credentials {
            server: code.server.clone(),
            key: paired.key,
            account: paired.account,
        },
        paired.transcoder,
    ))
}

pub struct Client {
    http: reqwest::Client,
    credentials: Credentials,
}

impl Client {
    pub fn new(credentials: Credentials) -> Client {
        Client::with_timeout(credentials, REQUEST_LIMIT)
    }

    pub(crate) fn server(&self) -> &Url {
        &self.credentials.server
    }

    /// A shorter limit for tests.
    #[doc(hidden)]
    pub fn with_timeout(credentials: Credentials, limit: Duration) -> Client {
        Client {
            http: http(limit),
            credentials,
        }
    }

    async fn call<B: Serialize>(
        &self,
        route: &str,
        body: &B,
    ) -> Result<reqwest::Response, ApiError> {
        send(
            &self.http,
            &self.credentials.server,
            route,
            Some(&self.credentials.key),
            &self.credentials.key,
            body,
        )
        .await
    }

    async fn job_call<B: Serialize>(
        &self,
        job: Uuid,
        action: &str,
        body: &B,
    ) -> Result<reqwest::Response, ApiError> {
        self.call(&format!("jobs/{job}/{action}"), body).await
    }

    pub async fn check_in(&self, body: &CheckIn) -> Result<CheckInAnswer, ApiError> {
        decode(self.call("check-in", body).await?).await
    }

    pub async fn source(&self, job: Uuid) -> Result<Source, ApiError> {
        decode(self.job_call(job, "source", &serde_json::json!({})).await?).await
    }

    /// The original's content hash (see `hash`), which the server keeps
    /// only when the asset has none. Answered 204; 404 when the job is no
    /// longer this app's, and from a server without the route.
    pub async fn source_hash(&self, job: Uuid, hash: &str) -> Result<(), ApiError> {
        let body = serde_json::json!({ "hash": hash });
        self.job_call(job, "source-hash", &body).await.map(drop)
    }

    pub async fn output(&self, job: Uuid, out: &Output) -> Result<UploadPlan, ApiError> {
        #[derive(Deserialize)]
        struct Wrapper {
            upload: UploadPlan,
        }
        let wrapper: Wrapper = decode(self.job_call(job, "output", out).await?).await?;
        Ok(wrapper.upload)
    }

    pub async fn parts(&self, job: Uuid, numbers: &[u32]) -> Result<Vec<PartAddress>, ApiError> {
        #[derive(Deserialize)]
        struct Wrapper {
            parts: Vec<PartAddress>,
        }
        let body = serde_json::json!({ "numbers": numbers });
        let wrapper: Wrapper = decode(self.job_call(job, "parts", &body).await?).await?;
        Ok(wrapper.parts)
    }

    /// `{}` for a single upload, `{"parts": [...]}` otherwise. A 404 can mean the
    /// result was stored by an earlier call whose answer was lost: still `Gone`.
    pub async fn done(&self, job: Uuid, parts: &[SentPart]) -> Result<(), ApiError> {
        let body = if parts.is_empty() {
            serde_json::json!({})
        } else {
            serde_json::json!({ "parts": parts })
        };
        self.job_call(job, "done", &body).await.map(drop)
    }

    /// The detail is cut to 200 characters, on a character boundary.
    pub async fn fail(&self, job: Uuid, reason: Reason, detail: &str) -> Result<(), ApiError> {
        let detail: String = detail.chars().take(DETAIL_CHARS).collect();
        let body = serde_json::json!({ "reason": reason, "detail": detail });
        self.job_call(job, "fail", &body).await.map(drop)
    }
}
