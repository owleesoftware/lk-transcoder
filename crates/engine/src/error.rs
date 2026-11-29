//! How a job ends when it does not end with a variant.

/// Each variant with a `String` holds the detail, which never holds more than a
/// tool's last line or the server's code.
#[derive(Debug, thiserror::Error)]
pub enum JobError {
    #[error("unsupported input: {0}")]
    Unsupported(String),
    #[error("the encoder failed: {0}")]
    Encoder(String),
    #[error("the download failed: {0}")]
    Download(String),
    #[error("the upload failed: {0}")]
    Upload(String),
    #[error("no space: {0}")]
    NoSpace(String),
    /// The server failed the job itself and said why: its code. Only `output`
    /// gives it, for the four codes with which the server fails the job.
    #[error("the server refused the job: {0}")]
    Refused(String),
    #[error("the job was cancelled")]
    Cancelled,
    #[error("the job is no longer this app's")]
    Gone,
    #[error("the server does not accept the key")]
    Unauthorized,
}
