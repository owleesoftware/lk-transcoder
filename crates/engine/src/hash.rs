//! The content hash of an original, made as the browser makes it (Dropbox's
//! content hash): the SHA-256 of each block of 4 MiB (the last may be
//! shorter), then the SHA-256 of those digests one after another, in
//! lowercase hex. A file of one block is hashed twice all the same.
//!
//! The server asks for it (`hashWanted` in `source`) when the asset has none
//! yet. The app makes it only from bytes it reads anyway, or, for an original
//! on a drive, by reading the file once beside the encode.

use std::path::Path;

use sha2::{Digest, Sha256};
use tokio::io::AsyncReadExt;
use tokio_util::sync::CancellationToken;

/// The bytes of one block.
pub const BLOCK: usize = 4 * 1024 * 1024;

/// The bytes read at a time from a file.
const READ: usize = 1024 * 1024;

/// A content hash made from bytes given in order, in pieces of any size.
#[derive(Default)]
pub struct ContentHash {
    /// The digests of the blocks done.
    digests: Sha256,
    /// The block being read.
    block: Sha256,
    in_block: usize,
}

impl ContentHash {
    pub fn new() -> ContentHash {
        ContentHash::default()
    }

    pub fn update(&mut self, mut bytes: &[u8]) {
        while !bytes.is_empty() {
            let take = (BLOCK - self.in_block).min(bytes.len());
            self.block.update(&bytes[..take]);
            self.in_block += take;
            bytes = &bytes[take..];
            if self.in_block == BLOCK {
                let digest = std::mem::take(&mut self.block).finalize();
                self.digests.update(digest);
                self.in_block = 0;
            }
        }
    }

    /// The hash, 64 lowercase hex digits.
    pub fn finish(mut self) -> String {
        if self.in_block > 0 {
            self.digests.update(self.block.finalize());
        }
        hex(&self.digests.finalize())
    }
}

/// The content hash of `bytes`.
pub fn content_hash(bytes: &[u8]) -> String {
    let mut hash = ContentHash::new();
    hash.update(bytes);
    hash.finish()
}

/// The content hash of the file at `path`, read once, a mebibyte at a time;
/// `None` when it cannot be read or `cancel` fires first.
pub async fn hash_file(path: &Path, cancel: &CancellationToken) -> Option<String> {
    let mut file = tokio::fs::File::open(path).await.ok()?;
    let mut buffer = vec![0; READ];
    let mut hash = ContentHash::new();
    loop {
        let read = tokio::select! {
            biased;
            () = cancel.cancelled() => return None,
            read = file.read(&mut buffer) => read.ok()?,
        };
        if read == 0 {
            return Some(hash.finish());
        }
        hash.update(&buffer[..read]);
    }
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIB: usize = 1024 * 1024;

    /// The browser's answers for the same bytes.
    #[test]
    fn the_hash_is_the_browsers() {
        assert_eq!(
            content_hash(b"hello world"),
            "bc62d4b80d9e36da29c16c5d4d9f11731f36052c72401a76c23c0fb5a9b74423"
        );
        assert_eq!(
            content_hash(&vec![0; 4 * MIB]),
            "c7e946d101855255d919ef0c70718633adf77d3dfb3adeeecf5d0cb4e951be58"
        );
        assert_eq!(
            content_hash(&vec![0; 4 * MIB + 1]),
            "14a4d47f23a30177885d9820122f17d2d3a55fe63f7f5c27b95f689e0b2accd6"
        );
        assert_eq!(
            content_hash(&ramp(10 * MIB)),
            "9b168152f37a1b2c33d9b26ca4a679d5f99f84f8c070fd3a4491d52cbfe96af4"
        );
    }

    /// Byte `i` is `i % 251`, so no block is like another.
    fn ramp(len: usize) -> Vec<u8> {
        (0..len).map(|i| (i % 251) as u8).collect()
    }

    #[test]
    fn pieces_of_any_size_give_the_same_hash() {
        let bytes = ramp(10 * MIB);
        let whole = content_hash(&bytes);
        for piece in [1, 7, 65_536, BLOCK - 1, BLOCK, BLOCK + 3] {
            let mut hash = ContentHash::new();
            for chunk in bytes.chunks(piece) {
                hash.update(chunk);
            }
            assert_eq!(hash.finish(), whole, "pieces of {piece}");
        }
    }

    #[tokio::test]
    async fn a_file_is_hashed_as_its_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("original");
        let bytes = ramp(10 * MIB);
        std::fs::write(&file, &bytes).unwrap();
        let cancel = CancellationToken::new();
        assert_eq!(
            hash_file(&file, &cancel).await.as_deref(),
            Some(content_hash(&bytes).as_str())
        );
        assert_eq!(hash_file(&dir.path().join("missing"), &cancel).await, None);
        cancel.cancel();
        assert_eq!(hash_file(&file, &cancel).await, None);
    }
}
