//! The JPEG a camera embedded in a RAW file, found by reading only what
//! leads to it: a RAF's header, or the IFDs of a RAW of the TIFF family.
//! The container is told by its first bytes, never by its name. No RAW data
//! is ever decoded. The rules are the contract's ("Settled" item 8, as the
//! rulings amend it), the same in `lk-web`'s `embedded-jpeg.ts`, so that
//! both pick the same picture.

use std::collections::{HashMap, HashSet};

use crate::error::JobError;
use crate::ranged::Reader;

pub const NOT_RAW: &str = "not a RAW file the app can read";
pub const NO_PREVIEW: &str = "the RAW file holds no picture of its own";
/// A JPEG under this many pixels on its long side is too small.
pub const SMALLEST_SIDE: u32 = 160;

/// Where the chosen JPEG is in the file, its size from its SOF, and the
/// container's orientation (`None` when the container states none: the
/// JPEG's own EXIF then stands).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Preview {
    pub offset: u64,
    pub length: u64,
    pub width: u32,
    pub height: u32,
    pub orientation: Option<u8>,
}

const RAF_MAGIC: &[u8; 16] = b"FUJIFILMCCD-RAW ";
const TIFF_MAGIC: [&[u8; 4]; 6] = [b"II*\0", b"MM\0*", b"IIRO", b"IIRS", b"MMOR", b"IIU\0"];
/// Enough of the start for a RAF's offset and length (84 to 92) and a TIFF's header.
const HEAD: u64 = 92;

const MAX_IFDS: usize = 64;
const MAX_ENTRIES: u16 = 1000;
const MAX_MARKERS: usize = 64;
/// The first bytes of a candidate read at once for its markers.
const WINDOW: u64 = 64 * 1024;

/// The largest JPEG of SOF0, SOF1 or SOF2 the RAW holds, by width × height,
/// then by length; `Unsupported` with `NOT_RAW`, `NO_PREVIEW`, or "too
/// small" for one under `SMALLEST_SIDE` on its long side.
pub async fn embedded_jpeg(reader: &Reader) -> Result<Preview, JobError> {
    let head = read_upto(reader, 0, HEAD).await?;
    let unsupported = |d: &str| JobError::Unsupported(d.into());
    let (candidates, orientation) = if head.starts_with(RAF_MAGIC) {
        let candidates = if head.len() >= 92 {
            vec![(be32(&head[84..88]) as u64, be32(&head[88..92]) as u64)]
        } else {
            Vec::new()
        };
        (candidates, None)
    } else if head.len() >= 8 && TIFF_MAGIC.iter().any(|m| head.starts_with(*m)) {
        let le = head[0] == b'I';
        walk_tiff(reader, le, u32_of(&head[4..8], le) as u64).await?
    } else {
        // a CR3 (`ftypcrx ` at 4) included, until it is read
        return Err(unsupported(NOT_RAW));
    };

    let Some((offset, length, frame)) = largest(reader, &candidates).await? else {
        return Err(unsupported(NO_PREVIEW));
    };
    if frame.width.max(frame.height) < SMALLEST_SIDE {
        return Err(JobError::Unsupported(format!(
            "the RAW file's own picture is too small ({} by {})",
            frame.width, frame.height
        )));
    }
    Ok(Preview {
        offset,
        length,
        width: frame.width,
        height: frame.height,
        orientation,
    })
}

/// The preview's bytes, with the container's orientation written in when
/// it states one.
pub async fn extract(reader: &Reader, preview: &Preview) -> Result<Vec<u8>, JobError> {
    let jpeg = reader.read(preview.offset, preview.length).await?;
    Ok(match preview.orientation {
        Some(orientation) => with_orientation(&jpeg, orientation),
        None => jpeg,
    })
}

/// The JPEG with one APP1 right after SOI holding only `orientation`, and
/// none of its own EXIF APP1s: every other segment up to SOS, and all from
/// SOS on, as it was. Bytes that are not a JPEG come back as they are.
pub fn with_orientation(jpeg: &[u8], orientation: u8) -> Vec<u8> {
    if !jpeg.starts_with(&[0xFF, 0xD8]) {
        return jpeg.to_vec();
    }
    let mut tiff = Vec::with_capacity(26);
    tiff.extend(b"MM\0*");
    tiff.extend(8u32.to_be_bytes());
    tiff.extend(1u16.to_be_bytes());
    tiff.extend(0x0112u16.to_be_bytes());
    tiff.extend(3u16.to_be_bytes());
    tiff.extend(1u32.to_be_bytes());
    tiff.extend([0, orientation, 0, 0]);
    tiff.extend(0u32.to_be_bytes());
    let mut out = Vec::with_capacity(jpeg.len() + 36);
    out.extend([0xFF, 0xD8, 0xFF, 0xE1]);
    out.extend((2 + 6 + tiff.len() as u16).to_be_bytes());
    out.extend(b"Exif\0\0");
    out.extend(tiff);

    let mut p = 2;
    loop {
        if p + 2 > jpeg.len() || jpeg[p] != 0xFF {
            out.extend(&jpeg[p.min(jpeg.len())..]);
            break;
        }
        let m = jpeg[p + 1];
        if m == 0xFF {
            out.push(0xFF);
            p += 1;
            continue;
        }
        if is_standalone(m) {
            out.extend(&jpeg[p..p + 2]);
            p += 2;
            continue;
        }
        if m == 0xDA || m == 0xD9 || p + 4 > jpeg.len() {
            out.extend(&jpeg[p..]);
            break;
        }
        let end = (p + 2 + be16(&jpeg[p + 2..p + 4]) as usize).min(jpeg.len());
        let segment = &jpeg[p..end];
        let own_exif = m == 0xE1 && segment.get(4..10) == Some(b"Exif\0\0");
        if !own_exif {
            out.extend(segment);
        }
        p = end;
    }
    out
}

// --- the TIFF family -------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Main,
    Olympus,
    Pentax,
}

#[derive(Clone, Copy)]
struct Ifd {
    at: u64,
    /// What its offsets count from.
    base: u64,
    le: bool,
    kind: Kind,
    /// IFD0, the only one whose orientation counts.
    first: bool,
}

type Candidate = (u64, u64);

/// Walks IFD0 and what it leads to, depth first: within each IFD its
/// SubIFDs (0x014A), then the Exif IFD (0x8769), then the ORF or PEF maker
/// note, then the next IFD of the chain; each IFD once. The work is bounded:
/// every IFD whose count is read counts toward the 64 (one of too many
/// entries too), each pointer tag is acted on once per IFD (its first
/// entry), and no IFD is queued once those read and those queued make 64.
/// Gives the candidates in the order found and IFD0's orientation.
async fn walk_tiff(
    reader: &Reader,
    le: bool,
    ifd0: u64,
) -> Result<(Vec<Candidate>, Option<u8>), JobError> {
    let size = reader.size();
    let mut candidates = Vec::new();
    let mut orientation = None;
    let mut stack = vec![Ifd {
        at: ifd0,
        base: 0,
        le,
        kind: Kind::Main,
        first: true,
    }];
    let mut seen = HashSet::new();
    let mut visited = 0;
    while visited < MAX_IFDS
        && let Some(ifd) = stack.pop()
    {
        if seen.contains(&ifd.at) || ifd.at + 2 > size {
            continue;
        }
        seen.insert(ifd.at);
        visited += 1;
        let count = u16_of(&reader.read(ifd.at, 2).await?, ifd.le);
        if count > MAX_ENTRIES {
            continue;
        }
        // An IFD cut off by the end of the file gives the entries it holds.
        let bytes = read_upto(reader, ifd.at + 2, count as u64 * 12 + 4).await?;
        let Ifd { base, le, .. } = ifd;
        let child = |at: u64, base: u64, le: bool, kind: Kind| Ifd {
            at,
            base,
            le,
            kind,
            first: false,
        };
        let (mut subs, mut exif, mut notes) = (Vec::new(), Vec::new(), Vec::new());
        let mut values = HashMap::new();
        let mut counts = HashMap::new();
        let mut rw2 = None;
        let mut pointers = HashSet::new();
        for (i, e) in bytes
            .as_chunks::<12>()
            .0
            .iter()
            .take(count as usize)
            .enumerate()
        {
            let tag = u16_of(&e[0..2], le);
            let kind = u16_of(&e[2..4], le);
            let n = u32_of(&e[4..8], le) as u64;
            let field = u32_of(&e[8..12], le) as u64;
            let inline = type_size(kind) * n <= 4;
            let field_at = ifd.at + 2 + i as u64 * 12 + 8;
            let value_at = if inline { field_at } else { base + field };
            let value = match kind {
                3 => u16_of(&e[8..10], le) as u64,
                1 | 7 => e[8] as u64,
                _ => field,
            };
            values.insert(tag, value);
            counts.insert(tag, n);
            let pointer = matches!(
                (ifd.kind, tag),
                (Kind::Main, 0x014A | 0x8769 | 0x927C) | (Kind::Olympus, 0x2020)
            );
            if pointer && !pointers.insert(tag) {
                continue;
            }
            match (ifd.kind, tag) {
                (Kind::Main, 0x0112) => {
                    if ifd.first && kind == 3 && (1..=8).contains(&value) {
                        orientation = Some(value as u8);
                    }
                }
                (Kind::Main, 0x002E) => rw2 = Some((value_at, n)),
                (Kind::Main, 0x014A) => {
                    let n = n.min(MAX_IFDS as u64);
                    let list = if n == 1 {
                        vec![field]
                    } else {
                        let offsets = read_upto(reader, base + field, n * 4).await?;
                        let offsets = offsets.as_chunks::<4>().0;
                        offsets.iter().map(|v| u32_of(v, le) as u64).collect()
                    };
                    subs.extend(
                        list.into_iter()
                            .map(|v| child(base + v, base, le, Kind::Main)),
                    );
                }
                (Kind::Main, 0x8769) => exif.push(child(base + field, base, le, Kind::Main)),
                (Kind::Main, 0x927C) => {
                    let note = read_upto(reader, value_at, 12).await?;
                    let order = |at: usize| match note.get(at..at + 2) {
                        Some(b"II") => Some(true),
                        Some(b"MM") => Some(false),
                        _ => None,
                    };
                    if note.starts_with(b"OLYMPUS\0")
                        && let Some(le) = order(8)
                    {
                        notes.push(child(value_at + 12, value_at, le, Kind::Olympus));
                    } else if note.starts_with(b"AOC\0")
                        && let Some(le) = order(4)
                    {
                        notes.push(child(value_at + 6, 0, le, Kind::Pentax));
                    }
                }
                (Kind::Olympus, 0x2020) => {
                    notes.push(child(base + field, base, le, Kind::Olympus));
                }
                _ => {}
            }
        }
        let pair = |offset: u16, length: u16| match (values.get(&offset), values.get(&length)) {
            (Some(o), Some(l)) => Some((base + o, *l)),
            _ => None,
        };
        let mut next = None;
        match ifd.kind {
            Kind::Main => {
                candidates.extend(pair(0x0201, 0x0202));
                let single = |tag| counts.get(&tag) == Some(&1);
                if matches!(values.get(&0x0103), Some(6 | 7)) && single(0x0111) && single(0x0117) {
                    candidates.extend(pair(0x0111, 0x0117));
                }
                candidates.extend(rw2);
                if let Some(v) = bytes.get(count as usize * 12..count as usize * 12 + 4) {
                    let v = u32_of(v, le) as u64;
                    if v != 0 {
                        next = Some(child(base + v, base, le, Kind::Main));
                    }
                }
            }
            Kind::Olympus => candidates.extend(pair(0x0101, 0x0102)),
            Kind::Pentax => candidates.extend(pair(0x0004, 0x0003)),
        }
        // the first that fit, pushed in reverse, so the first is walked first
        let room = MAX_IFDS.saturating_sub(visited + stack.len());
        let children = subs.into_iter().chain(exif).chain(notes).chain(next);
        let children: Vec<Ifd> = children.take(room).collect();
        stack.extend(children.into_iter().rev());
    }
    Ok((candidates, orientation))
}

fn type_size(kind: u16) -> u64 {
    match kind {
        3 | 8 => 2,
        4 | 9 | 11 | 13 => 4,
        5 | 10 | 12 => 8,
        _ => 1,
    }
}

// --- the JPEG's markers ------------------------------------------------------

struct Frame {
    width: u32,
    height: u32,
}

/// The largest candidate that is a JPEG of SOF0 to SOF2: by width × height,
/// then by length; the first found on a full tie.
async fn largest(
    reader: &Reader,
    candidates: &[Candidate],
) -> Result<Option<(u64, u64, Frame)>, JobError> {
    let mut best: Option<(u64, u64, Frame)> = None;
    let mut seen = HashSet::new();
    for &(offset, length) in candidates {
        if !seen.insert((offset, length)) {
            continue;
        }
        // A damaged candidate is passed over, never fails the search; a
        // failed read or a cancel still ends it.
        let frame = match frame_of(reader, offset, length).await {
            Ok(Some(frame)) => frame,
            Ok(None) | Err(JobError::Unsupported(_)) => continue,
            Err(error) => return Err(error),
        };
        let area = |f: &Frame| f.width as u64 * f.height as u64;
        let better = match &best {
            None => true,
            Some((_, l, f)) => area(&frame) > area(f) || (area(&frame) == area(f) && length > *l),
        };
        if better {
            best = Some((offset, length, frame));
        }
    }
    Ok(best)
}

/// The size of the JPEG of `length` bytes at `offset`, from its first SOF,
/// when that is SOF0, SOF1 or SOF2. At most 64 markers are walked, within
/// its length; 0xFF fill bytes between them are skipped.
async fn frame_of(reader: &Reader, offset: u64, length: u64) -> Result<Option<Frame>, JobError> {
    let Some(end) = offset.checked_add(length).filter(|e| *e <= reader.size()) else {
        return Ok(None);
    };
    if length < 4 {
        return Ok(None);
    }
    let window = reader.read(offset, length.min(WINDOW)).await?;
    // Nothing at or past the candidate's end: a segment that says it runs
    // on beyond it ends the walk.
    let get = async |at: u64, n: u64| -> Result<Vec<u8>, JobError> {
        let n = n.min(end.saturating_sub(at));
        if n == 0 {
            return Ok(Vec::new());
        }
        let from = at - offset;
        if from + n <= window.len() as u64 {
            Ok(window[from as usize..(from + n) as usize].to_vec())
        } else {
            reader.read(at, n).await
        }
    };
    if !window.starts_with(&[0xFF, 0xD8]) {
        return Ok(None);
    }
    let mut p = offset + 2;
    for _ in 0..MAX_MARKERS {
        let h = get(p, 4).await?;
        if h.len() < 2 || h[0] != 0xFF {
            break;
        }
        let m = h[1];
        if m == 0xFF {
            p += 1;
            continue;
        }
        if is_standalone(m) {
            p += 2;
            continue;
        }
        if m == 0xD9 || m == 0xDA || h.len() < 4 {
            break;
        }
        let len = be16(&h[2..4]) as u64;
        if len < 2 {
            break;
        }
        if is_sof(m) {
            let s = get(p, 9).await?;
            if s.len() < 9 || m > 0xC2 {
                return Ok(None);
            }
            return Ok(Some(Frame {
                height: be16(&s[5..7]) as u32,
                width: be16(&s[7..9]) as u32,
            }));
        }
        p += 2 + len;
    }
    Ok(None)
}

/// TEM, RST0–7 and SOI: markers with no length.
fn is_standalone(m: u8) -> bool {
    m == 0x01 || (0xD0..=0xD8).contains(&m)
}

/// SOF0 to SOF15, but DHT (C4), JPG (C8) and DAC (CC).
fn is_sof(m: u8) -> bool {
    (0xC0..=0xCF).contains(&m) && !matches!(m, 0xC4 | 0xC8 | 0xCC)
}

// --- bytes -----------------------------------------------------------------

/// Up to `len` bytes at `at`, fewer at the end of the file, none past it.
async fn read_upto(reader: &Reader, at: u64, len: u64) -> Result<Vec<u8>, JobError> {
    let len = len.min(reader.size().saturating_sub(at));
    reader.read(at.min(reader.size()), len).await
}

fn be16(b: &[u8]) -> u16 {
    u16::from_be_bytes([b[0], b[1]])
}

fn be32(b: &[u8]) -> u32 {
    u32::from_be_bytes([b[0], b[1], b[2], b[3]])
}

fn u16_of(b: &[u8], le: bool) -> u16 {
    let b = [b[0], b[1]];
    if le {
        u16::from_le_bytes(b)
    } else {
        u16::from_be_bytes(b)
    }
}

fn u32_of(b: &[u8], le: bool) -> u32 {
    let b = [b[0], b[1], b[2], b[3]];
    if le {
        u32::from_le_bytes(b)
    } else {
        u32::from_be_bytes(b)
    }
}
