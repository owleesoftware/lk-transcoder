//! A stand-in bucket that answers `Range` as R2 does: `bytes=a-b` and
//! `bytes=a-` get a 206 with `Content-Range`; no `Range`, or `whole`, gets a
//! 200 with every byte.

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
