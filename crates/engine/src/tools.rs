//! The tools (FFmpeg and libvips, the pinned Windows builds the app fetches, or
//! copies of one's own), run as child processes with a list of arguments and
//! never through a shell.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Mutex;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

use crate::error::JobError;

/// What `run` keeps of each output, at most.
const KEPT_BYTES: usize = 1 << 20;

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

    /// The tools as the app lays them out under `dir`: `ffmpeg/` with FFmpeg's
    /// two programs, `vips/bin/` with libvips's.
    pub fn in_dir(dir: &Path) -> Tools {
        Tools::on_path()
            .with_ffmpeg_in(&dir.join("ffmpeg"))
            .with_vips_in(&dir.join("vips").join("bin"))
    }

    /// These tools, with `ffmpeg.exe` and `ffprobe.exe` taken from `dir`.
    pub fn with_ffmpeg_in(self, dir: &Path) -> Tools {
        Tools {
            ffmpeg: dir.join("ffmpeg.exe"),
            ffprobe: dir.join("ffprobe.exe"),
            ..self
        }
    }

    /// These tools, with `vips.exe` and `vipsheader.exe` taken from `dir`.
    pub fn with_vips_in(self, dir: &Path) -> Tools {
        Tools {
            vips: dir.join("vips.exe"),
            vipsheader: dir.join("vipsheader.exe"),
            ..self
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
pub(crate) const TOO_LONG: &str = "the tool took too long";

/// Runs a program to its end with stdin closed. When cancel fires the child is killed
/// and the answer is Err(JobError::Cancelled); when it runs longer than `limit`
/// it is killed too, and the answer is `Encoder("the tool took too long")`.
/// Without a `limit` it may run as long as it runs. On Windows the child gets
/// no console window.
pub async fn run(
    program: &Path,
    args: &[OsString],
    cancel: &CancellationToken,
    limit: Option<Duration>,
) -> Result<Ran, JobError> {
    run_with(program, args, None, cancel, limit, Stdout::Keep).await
}

/// `run`, with the child's working directory set to `dir`: libvips splits a
/// list of images at spaces, so the list names them from there, never by a
/// path that may hold a space.
pub async fn run_in(
    program: &Path,
    args: &[OsString],
    dir: &Path,
    cancel: &CancellationToken,
    limit: Option<Duration>,
) -> Result<Ran, JobError> {
    run_with(program, args, Some(dir), cancel, limit, Stdout::Keep).await
}

/// `run`, with each line of the standard output handed to `line` as the
/// program writes it, without its line ending, and none of it kept: the
/// answer's `stdout` is empty. A line longer than `KEPT_LINE` bytes is
/// skipped. The error output is kept as `run` keeps it. `line` answers
/// whether the line showed the work moving: when none does for `quiet`
/// (from the start, or since the last), the child is killed and the answer
/// is `Encoder("the tool stopped answering")`. Without a `quiet`, the lines
/// are handed on and nothing is watched.
pub async fn run_lines(
    program: &Path,
    args: &[OsString],
    cancel: &CancellationToken,
    limit: Option<Duration>,
    quiet: Option<Duration>,
    line: &(dyn Fn(&str) -> bool + Sync),
) -> Result<Ran, JobError> {
    run_with(
        program,
        args,
        None,
        cancel,
        limit,
        Stdout::Lines(line, quiet),
    )
    .await
}

/// The longest line of the standard output `run_lines` hands on, in bytes.
const KEPT_LINE: usize = 64 * 1024;

/// What becomes of a program's standard output.
#[derive(Clone, Copy)]
enum Stdout<'a> {
    /// Its start is kept, as `Ran::stdout`.
    Keep,
    /// Each line is handed on as it comes; none that moves for the
    /// duration, when there is one, ends the child.
    Lines(&'a (dyn Fn(&str) -> bool + Sync), Option<Duration>),
}

/// What a tool that went quiet for too long ends with.
const QUIET: &str = "the tool stopped answering";

async fn run_with(
    program: &Path,
    args: &[OsString],
    dir: Option<&Path>,
    cancel: &CancellationToken,
    limit: Option<Duration>,
    out: Stdout<'_>,
) -> Result<Ran, JobError> {
    let mut command = Command::new(program);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if let Some(dir) = dir {
        command.current_dir(dir);
    }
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
        .map_err(|e| JobError::Encoder(format!("cannot run {}: {e}", tool_name(program))))?;
    let stdout = child.stdout.take().expect("stdout is piped");
    let stderr = child.stderr.take().expect("stderr is piped");
    let moved = Mutex::new(tokio::time::Instant::now());
    let read_stdout = async {
        match out {
            Stdout::Keep => keep(stdout, Keep::Start).await,
            Stdout::Lines(line, _) => {
                let watched = |text: &str| {
                    if line(text) {
                        *moved.lock().unwrap_or_else(|e| e.into_inner()) =
                            tokio::time::Instant::now();
                    }
                };
                each_line(stdout, &watched).await;
                Vec::new()
            }
        }
    };
    let quiet = match out {
        Stdout::Keep => None,
        Stdout::Lines(_, quiet) => quiet,
    };

    tokio::select! {
        // Both outputs are read while waiting, so a full pipe never blocks the child.
        (status, stdout, stderr) = async {
            tokio::join!(child.wait(), read_stdout, keep(stderr, Keep::End))
        } => {
            let status = status.map_err(|e| {
                JobError::Encoder(format!("lost {}: {e}", tool_name(program)))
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
        () = past(limit) => {
            let _ = child.kill().await;
            Err(JobError::Encoder(TOO_LONG.to_owned()))
        }
        () = went_quiet(&moved, quiet) => {
            let _ = child.kill().await;
            Err(JobError::Encoder(QUIET.to_owned()))
        }
    }
}

/// Ends once `limit` has passed; never without one, and then no timer is made.
async fn past(limit: Option<Duration>) {
    match limit {
        Some(limit) => tokio::time::sleep(limit).await,
        None => std::future::pending().await,
    }
}

/// Ends once `quiet` has passed since `moved` last marked the time; never
/// without a `quiet`.
async fn went_quiet(moved: &Mutex<tokio::time::Instant>, quiet: Option<Duration>) {
    let Some(quiet) = quiet else {
        return std::future::pending().await;
    };
    loop {
        let deadline = *moved.lock().unwrap_or_else(|e| e.into_inner()) + quiet;
        if tokio::time::Instant::now() >= deadline {
            return;
        }
        tokio::time::sleep_until(deadline).await;
    }
}

/// Reads a stream to its end and hands on each line of it, without its `\n`
/// or `\r\n`; a line longer than `KEPT_LINE` is skipped whole, and a last
/// line without an ending is handed on too.
async fn each_line(mut stream: impl AsyncRead + Unpin, line: &(dyn Fn(&str) + Sync)) {
    let mut pending: Vec<u8> = Vec::new();
    let mut too_long = false;
    let mut buffer = vec![0u8; 64 * 1024];
    let hand_on = |bytes: &[u8]| {
        let bytes = bytes.strip_suffix(b"\r").unwrap_or(bytes);
        line(&String::from_utf8_lossy(bytes));
    };
    loop {
        let n = match stream.read(&mut buffer).await {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        let mut rest = &buffer[..n];
        while let Some(end) = rest.iter().position(|&b| b == b'\n') {
            if !too_long {
                pending.extend_from_slice(&rest[..end]);
                hand_on(&pending);
            }
            pending.clear();
            too_long = false;
            rest = &rest[end + 1..];
        }
        if !too_long {
            pending.extend_from_slice(rest);
            if pending.len() > KEPT_LINE {
                pending.clear();
                too_long = true;
            }
        }
    }
    if !too_long && !pending.is_empty() {
        hand_on(&pending);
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

/// The most characters of a tool's line that a detail keeps.
const LINE_CHARS: usize = 200;

pub(crate) fn cut_line(line: &str) -> String {
    line.chars().take(LINE_CHARS).collect()
}

/// The last line a tool wrote to its error output, cut to 200 characters.
pub(crate) fn last_line(stderr: &str) -> String {
    cut_line(
        stderr
            .lines()
            .map(str::trim)
            .rfind(|line| !line.is_empty())
            .unwrap_or(""),
    )
}

/// The first line a tool wrote to its error output, cut to 200 characters.
pub(crate) fn first_line(stderr: &str) -> String {
    cut_line(
        stderr
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .unwrap_or(""),
    )
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use tokio::io::AsyncReadExt;

    use super::*;

    #[tokio::test]
    async fn lines_are_handed_on_whole() {
        let long = vec![b'x'; KEPT_LINE + 1];
        // Each part is one read: lines split across reads come whole.
        let stream = (&b"out_time_us=1"[..])
            .chain(&b"00\r\nprogress=continue\n"[..])
            .chain(&long[..])
            .chain(&b"\n\nlast"[..]);
        let seen = Mutex::new(Vec::new());
        each_line(stream, &|line| seen.lock().unwrap().push(line.to_owned())).await;
        assert_eq!(
            seen.into_inner().unwrap(),
            ["out_time_us=100", "progress=continue", "", "last"]
        );
    }
}
