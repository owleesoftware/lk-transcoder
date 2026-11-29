//! The bundled tools, run as child processes with a list of arguments and never
//! through a shell.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

use crate::error::JobError;

/// What `run` keeps of each output, at most.
const KEPT_BYTES: usize = 1 << 20;

/// Where the four programs are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tools {
    pub vips: PathBuf,
    pub vipsheader: PathBuf,
    pub ffmpeg: PathBuf,
    pub ffprobe: PathBuf,
}

impl Tools {
    /// The bare names, found by the system.
    pub fn on_path() -> Tools {
        Tools {
            vips: PathBuf::from("vips"),
            vipsheader: PathBuf::from("vipsheader"),
            ffmpeg: PathBuf::from("ffmpeg"),
            ffprobe: PathBuf::from("ffprobe"),
        }
    }

    /// The tools as the installer lays them out under `dir`.
    pub fn in_dir(dir: &Path) -> Tools {
        Tools {
            vips: dir.join("vips").join("bin").join("vips.exe"),
            vipsheader: dir.join("vips").join("bin").join("vipsheader.exe"),
            ffmpeg: dir.join("ffmpeg").join("ffmpeg.exe"),
            ffprobe: dir.join("ffmpeg").join("ffprobe.exe"),
        }
    }

    /// `in_dir($LK_TRANSCODER_TOOLS)` when it is set, else `on_path()`.
    pub fn from_env() -> Tools {
        match std::env::var_os("LK_TRANSCODER_TOOLS") {
            Some(dir) if !dir.is_empty() => Tools::in_dir(Path::new(&dir)),
            _ => Tools::on_path(),
        }
    }
}

/// How a program ended. Each output is at most a megabyte: the start of stdout,
/// the end of stderr (where a tool's last word is).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ran {
    pub ok: bool,
    pub stdout: String,
    pub stderr: String,
}

/// What a tool that ran past its limit ends with.
const TOO_LONG: &str = "The tool took too long";

/// Runs a program to its end with stdin closed. When cancel fires the child is killed
/// and the answer is Err(JobError::Cancelled); when it runs longer than `limit`
/// it is killed too, and the answer is `Encoder("The tool took too long")`. On
/// Windows the child gets no console window.
pub async fn run(
    program: &Path,
    args: &[OsString],
    cancel: &CancellationToken,
    limit: Duration,
) -> Result<Ran, JobError> {
    let mut command = Command::new(program);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    if cancel.is_cancelled() {
        return Err(JobError::Cancelled);
    }
    let mut child = command
        .spawn()
        .map_err(|e| JobError::Encoder(format!("Cannot run {}: {e}", tool_name(program))))?;
    let stdout = child.stdout.take().expect("stdout is piped");
    let stderr = child.stderr.take().expect("stderr is piped");

    tokio::select! {
        // Both outputs are read while waiting, so a full pipe never blocks the child.
        (status, stdout, stderr) = async {
            tokio::join!(child.wait(), keep(stdout, Keep::Start), keep(stderr, Keep::End))
        } => {
            let status = status.map_err(|e| {
                JobError::Encoder(format!("Lost {}: {e}", tool_name(program)))
            })?;
            Ok(Ran {
                ok: status.success(),
                stdout: String::from_utf8_lossy(&stdout).into_owned(),
                stderr: String::from_utf8_lossy(&stderr).into_owned(),
            })
        }
        () = cancel.cancelled() => {
            // `kill` waits for the child too, so no process is left.
            let _ = child.kill().await;
            Err(JobError::Cancelled)
        }
        () = tokio::time::sleep(limit) => {
            let _ = child.kill().await;
            Err(JobError::Encoder(TOO_LONG.to_owned()))
        }
    }
}

/// The program's name without its directory or `.exe`.
fn tool_name(program: &Path) -> String {
    program
        .file_stem()
        .unwrap_or(program.as_os_str())
        .to_string_lossy()
        .into_owned()
}

#[derive(Clone, Copy)]
enum Keep {
    Start,
    End,
}

/// Reads a stream to its end and keeps at most `KEPT_BYTES` of it.
async fn keep(mut stream: impl AsyncRead + Unpin, which: Keep) -> Vec<u8> {
    let mut kept = Vec::new();
    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        let n = match stream.read(&mut buffer).await {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        match which {
            Keep::Start => {
                let room = KEPT_BYTES.saturating_sub(kept.len());
                kept.extend_from_slice(&buffer[..n.min(room)]);
            }
            Keep::End => {
                kept.extend_from_slice(&buffer[..n]);
                if kept.len() > 2 * KEPT_BYTES {
                    kept.drain(..kept.len() - KEPT_BYTES);
                }
            }
        }
    }
    if let Keep::End = which
        && kept.len() > KEPT_BYTES
    {
        kept.drain(..kept.len() - KEPT_BYTES);
    }
    kept
}

/// The last line a tool wrote to its error output, cut to 200 characters.
pub(crate) fn last_line(stderr: &str) -> String {
    stderr
        .lines()
        .map(str::trim)
        .rfind(|line| !line.is_empty())
        .unwrap_or("")
        .chars()
        .take(200)
        .collect()
}
