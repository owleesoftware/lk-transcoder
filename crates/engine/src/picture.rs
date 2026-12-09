//! What kind of original a picture job is given, and how a HEIC is told
//! apart. The rule is the contract's, the same in the server and the web
//! client: a name whose extension is a RAW's is `Raw`, whatever its type;
//! otherwise a `video/…` type is `Video` and an `image/…` type `Image`.

use crate::api::SourceKind;

/// The RAW extensions, in lowercase, kept in step with `lk-services` and `lk-web`.
pub const RAW_EXTENSIONS: [&str; 22] = [
    "3fr", "arw", "cr2", "cr3", "crw", "dng", "erf", "iiq", "kdc", "mos", "mrw", "nef", "nrw",
    "orf", "pef", "raf", "rw2", "rwl", "sr2", "srf", "srw", "x3f",
];

/// The `ftyp` brands of a HEIF whose pictures are HEVC.
const HEVC_BRANDS: [&[u8; 4]; 6] = [b"heic", b"heix", b"heim", b"heis", b"hevc", b"hevx"];

/// The kind of an original from its name and content type, or `None` for
/// one no picture recipe applies to. The extension is what follows the
/// name's last `.`, in lowercase; a name with no `.`, or whose only `.` is
/// its first character (`.nef`), has none.
pub fn source_of(name: &str, content_type: &str) -> Option<SourceKind> {
    let extension = match name.rfind('.') {
        Some(dot) if dot > 0 => Some(name[dot + 1..].to_ascii_lowercase()),
        _ => None,
    };
    if extension.is_some_and(|ext| RAW_EXTENSIONS.contains(&ext.as_str())) {
        return Some(SourceKind::Raw);
    }
    let content_type = content_type.to_ascii_lowercase();
    if content_type.starts_with("video/") {
        Some(SourceKind::Video)
    } else if content_type.starts_with("image/") {
        Some(SourceKind::Image)
    } else {
        None
    }
}

/// Whether a file is a HEIF of HEVC pictures (a phone's HEIC), from its
/// first bytes (64 are enough): an `ftyp` box whose major brand, or one of
/// its compatible brands, is a HEVC brand.
pub fn is_hevc_heif(start: &[u8]) -> bool {
    if start.len() < 12 || &start[4..8] != b"ftyp" {
        return false;
    }
    let size = u32::from_be_bytes([start[0], start[1], start[2], start[3]]) as usize;
    let end = size.min(start.len());
    let is_hevc = |brand: &[u8; 4]| HEVC_BRANDS.contains(&brand);
    let major = start[8..12].as_chunks::<4>().0;
    let compatible = start
        .get(16..end)
        .map_or(&[][..], |brands| brands.as_chunks::<4>().0);
    major.iter().chain(compatible).any(is_hevc)
}
