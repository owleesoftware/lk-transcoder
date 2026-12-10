//! A stand-in bucket that answers `Range` as R2 does: `bytes=a-b` and
//! `bytes=a-` get a 206 with `Content-Range`; no `Range`, or `whole`, gets a
//! 200 with every byte. `Counted` is one that counts the bytes it sent.

#![allow(dead_code)]

use std::sync::Arc;
use std::time::Duration;

use wiremock::{Request, Respond, ResponseTemplate};

pub struct Ranges {
    pub bytes: Arc<Vec<u8>>,
    /// Each answer waits this long before its headers.
    pub delay: Option<Duration>,
    /// Every answer is a 200 with every byte, whatever was asked.
    pub whole: bool,
}

impl Ranges {
    pub fn new(bytes: Vec<u8>) -> Ranges {
        Ranges {
            bytes: Arc::new(bytes),
            delay: None,
            whole: false,
        }
    }
}

/// The first and last byte `range` names in a file of `len` bytes, the last
/// cut at the file's end.
fn bounds(range: &str, len: u64) -> Option<(u64, u64)> {
    let (first, last) = range.strip_prefix("bytes=")?.split_once('-')?;
    let first: u64 = first.parse().ok()?;
    let last: u64 = match last {
        "" => len.checked_sub(1)?,
        last => last.parse::<u64>().ok()?.min(len.checked_sub(1)?),
    };
    (first <= last).then_some((first, last))
}

impl Respond for Ranges {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        let len = self.bytes.len() as u64;
        let range = request
            .headers
            .get("range")
            .and_then(|value| value.to_str().ok());
        let answer = match range {
            Some(_) if self.whole => ResponseTemplate::new(200).set_body_bytes(&self.bytes[..]),
            None => ResponseTemplate::new(200).set_body_bytes(&self.bytes[..]),
            Some(range) => match bounds(range, len) {
                Some((first, last)) => ResponseTemplate::new(206)
                    .insert_header("content-range", format!("bytes {first}-{last}/{len}"))
                    .set_body_bytes(&self.bytes[first as usize..=last as usize]),
                None => ResponseTemplate::new(416)
                    .insert_header("content-range", format!("bytes */{len}")),
            },
        };
        match self.delay {
            Some(delay) => answer.set_delay(delay),
            None => answer,
        }
    }
}

/// The `Range` header of each request, in order; "" for a request without one.
pub fn asked(requests: &[Request]) -> Vec<String> {
    requests
        .iter()
        .map(|request| {
            request
                .headers
                .get("range")
                .and_then(|value| value.to_str().ok())
                .unwrap_or("")
                .to_owned()
        })
        .collect()
}

/// A stand-in bucket on a socket of its own that answers `Range` as
/// `Ranges` does, one request a connection, and counts the bytes of body it
/// managed to write: wiremock writes every body whole, so it cannot say
/// what a reader that hangs up early (FFmpeg, when it seeks) was sent.
pub struct Counted {
    pub url: url::Url,
    sent: Arc<std::sync::atomic::AtomicU64>,
    asked: Arc<std::sync::Mutex<Vec<String>>>,
}

impl Counted {
    pub async fn serve(bytes: Vec<u8>) -> Counted {
        use std::sync::atomic::{AtomicU64, Ordering};
        assert!(!bytes.is_empty(), "a file to serve");
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("a port");
        let address = listener.local_addr().expect("its address");
        let bytes = Arc::new(bytes);
        let sent = Arc::new(AtomicU64::new(0));
        let asked = Arc::new(std::sync::Mutex::new(Vec::new()));
        let (counter, log) = (sent.clone(), asked.clone());
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let (bytes, counter, log) = (bytes.clone(), counter.clone(), log.clone());
                tokio::spawn(async move {
                    let mut head = Vec::new();
                    let mut buffer = [0u8; 4096];
                    while !head.windows(4).any(|w| w == b"\r\n\r\n") {
                        match socket.read(&mut buffer).await {
                            Ok(0) | Err(_) => return,
                            Ok(n) => head.extend_from_slice(&buffer[..n]),
                        }
                    }
                    let head = String::from_utf8_lossy(&head).into_owned();
                    let range = head
                        .lines()
                        .filter_map(|line| line.split_once(':'))
                        .find(|(name, _)| name.trim().eq_ignore_ascii_case("range"))
                        .map(|(_, value)| value.trim().to_owned());
                    log.lock().unwrap().push(range.clone().unwrap_or_default());
                    let len = bytes.len() as u64;
                    let (status, first, last) = match range.as_deref().map(|r| bounds(r, len)) {
                        None => ("200 OK", 0, len.saturating_sub(1)),
                        Some(Some((first, last))) => ("206 Partial Content", first, last),
                        Some(None) => {
                            let _ = socket
                                .write_all(
                                    format!("HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */{len}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                                        .as_bytes(),
                                )
                                .await;
                            return;
                        }
                    };
                    let mut answer = format!(
                        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nAccept-Ranges: bytes\r\nConnection: close\r\n",
                        last + 1 - first
                    );
                    if status.starts_with("206") {
                        answer.push_str(&format!("Content-Range: bytes {first}-{last}/{len}\r\n"));
                    }
                    answer.push_str("\r\n");
                    if socket.write_all(answer.as_bytes()).await.is_err() {
                        return;
                    }
                    for part in bytes[first as usize..=last as usize].chunks(16 * 1024) {
                        if socket.write_all(part).await.is_err() {
                            return;
                        }
                        counter.fetch_add(part.len() as u64, Ordering::Relaxed);
                    }
                    let _ = socket.shutdown().await;
                });
            }
        });
        Counted {
            url: url::Url::parse(&format!("http://{address}/bucket/original?sig=SECRET_SIG"))
                .expect("an address"),
            sent,
            asked,
        }
    }

    /// The bytes of body written so far.
    pub fn sent(&self) -> u64 {
        self.sent.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// The `Range` header of each request so far, in order; "" for none.
    pub fn asked(&self) -> Vec<String> {
        self.asked.lock().unwrap().clone()
    }

    /// Counts from nothing again.
    pub fn reset(&self) {
        self.sent.store(0, std::sync::atomic::Ordering::Relaxed);
        self.asked.lock().unwrap().clear();
    }
}
