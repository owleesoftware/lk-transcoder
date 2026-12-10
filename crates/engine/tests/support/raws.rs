//! Small RAW containers built in memory, laid out as each maker lays out
//! its own, with JPEGs that parse but are never decoded. No RAW file is
//! kept in the repository.

#![allow(dead_code)]

/// A JPEG of SOI, one SOF of `sof` and EOI, with `padding` bytes of an APP0
/// before the SOF: enough to parse, never decoded.
pub fn jpeg_with(sof: u8, width: u16, height: u16, padding: usize) -> Vec<u8> {
    let mut out = vec![0xFF, 0xD8];
    let app0 = [b"JFIF\0".as_slice(), &[1, 1, 0, 0, 1, 0, 1, 0, 0]].concat();
    let app0 = [app0, vec![0; padding]].concat();
    out.extend([0xFF, 0xE0]);
    out.extend((app0.len() as u16 + 2).to_be_bytes());
    out.extend(app0);
    out.extend([0xFF, sof, 0, 17, 8]);
    out.extend(height.to_be_bytes());
    out.extend(width.to_be_bytes());
    out.extend([3, 1, 0x22, 0, 2, 0x11, 1, 3, 0x11, 1]);
    out.extend([0xFF, 0xD9]);
    out
}

/// SOI, APP0, SOF0, EOI: a baseline JPEG that parses, never decoded.
pub fn jpeg_stub(width: u16, height: u16) -> Vec<u8> {
    jpeg_with(0xC0, width, height, 0)
}

/// SOI, SOF3, EOI: lossless JPEG, a camera's raw data, never a candidate.
pub fn lossless_stub(width: u16, height: u16) -> Vec<u8> {
    let mut out = vec![0xFF, 0xD8, 0xFF, 0xC3, 0, 14, 16];
    out.extend(height.to_be_bytes());
    out.extend(width.to_be_bytes());
    out.extend([2, 1, 0x11, 0, 2, 0x11, 0]);
    out.extend([0xFF, 0xD9]);
    out
}

/// A RAF: its 160-byte header, the JPEG (offset at 84, length at 88, both
/// big-endian), then `raw_bytes` of raw data (offset at 100, length at 104).
pub fn raf(jpeg: &[u8], raw_bytes: usize) -> Vec<u8> {
    let mut out = vec![0; 160];
    out[..28].copy_from_slice(b"FUJIFILMCCD-RAW 0201FF383501");
    out[28..36].copy_from_slice(b"X-T5\0\0\0\0");
    out[84..88].copy_from_slice(&160u32.to_be_bytes());
    out[88..92].copy_from_slice(&(jpeg.len() as u32).to_be_bytes());
    let raw_at = 160 + jpeg.len() as u32;
    out[100..104].copy_from_slice(&raw_at.to_be_bytes());
    out[104..108].copy_from_slice(&(raw_bytes as u32).to_be_bytes());
    out.extend(jpeg);
    out.extend(std::iter::repeat_n(0x5A, raw_bytes));
    out
}

#[derive(Clone, Copy, Debug)]
pub enum Family {
    Cr2,
    Nef,
    Arw,
    Dng,
    Orf,
    Pef,
    Srw,
    Rw2,
}

pub const FAMILIES: [Family; 8] = [
    Family::Cr2,
    Family::Nef,
    Family::Arw,
    Family::Dng,
    Family::Orf,
    Family::Pef,
    Family::Srw,
    Family::Rw2,
];

const SHORT: u16 = 3;
const LONG: u16 = 4;
const UNDEFINED: u16 = 7;
const IFD: u16 = 13;

const COMPRESSION: u16 = 0x0103;
const STRIP_OFFSETS: u16 = 0x0111;
const ORIENTATION: u16 = 0x0112;
const STRIP_BYTE_COUNTS: u16 = 0x0117;
const JPEG_OFFSET: u16 = 0x0201;
const JPEG_LENGTH: u16 = 0x0202;
const SUB_IFDS: u16 = 0x014A;
const EXIF_IFD: u16 = 0x8769;
const MAKER_NOTE: u16 = 0x927C;
const RW2_JPEG: u16 = 0x002E;

/// The value of an entry: a number inline, a field to set later (`patch`),
/// or bytes written after the IFD.
enum Val {
    N(u32),
    Later,
    Data(Vec<u8>),
}

/// A TIFF written front to back: blobs and IFDs are appended, and an offset
/// not known yet is set later at the position `ifd` gave for it.
struct Tiff {
    be: bool,
    out: Vec<u8>,
}

/// Where an IFD went: its offset, the position of each entry's value (the
/// field when inline, the data when not) and of its next-IFD field.
struct Written {
    at: u32,
    value: Vec<usize>,
    next: usize,
}

impl Tiff {
    fn new(header: &[u8], be: bool) -> Tiff {
        Tiff {
            be,
            out: header.to_vec(),
        }
    }

    fn u16(&self, v: u16) -> [u8; 2] {
        if self.be {
            v.to_be_bytes()
        } else {
            v.to_le_bytes()
        }
    }

    fn u32(&self, v: u32) -> [u8; 4] {
        if self.be {
            v.to_be_bytes()
        } else {
            v.to_le_bytes()
        }
    }

    fn align(&mut self) {
        if self.out.len() % 2 == 1 {
            self.out.push(0);
        }
    }

    fn here(&self) -> u32 {
        self.out.len() as u32
    }

    fn set(&mut self, pos: usize, v: u32) {
        let bytes = self.u32(v);
        self.out[pos..pos + 4].copy_from_slice(&bytes);
    }

    fn blob(&mut self, bytes: &[u8]) -> u32 {
        self.align();
        let at = self.here();
        self.out.extend(bytes);
        at
    }

    /// An IFD of `entries` (tag, type, count, value), its data right after it,
    /// its next-IFD field 0 until set.
    fn ifd(&mut self, entries: Vec<(u16, u16, u32, Val)>) -> Written {
        self.align();
        let at = self.here();
        let data_at = at as usize + 2 + entries.len() * 12 + 4;
        let mut data = Vec::new();
        let mut value = Vec::new();
        let count = self.u16(entries.len() as u16);
        self.out.extend(count);
        for (tag, kind, n, val) in entries {
            let (tag, kind, n) = (self.u16(tag), self.u16(kind), self.u32(n));
            self.out.extend(tag);
            self.out.extend(kind);
            self.out.extend(n);
            let field = self.out.len();
            match val {
                Val::N(v) if kind == self.u16(SHORT) => {
                    let short = self.u16(v as u16);
                    self.out.extend(short);
                    self.out.extend([0, 0]);
                    value.push(field);
                }
                Val::N(v) => {
                    let long = self.u32(v);
                    self.out.extend(long);
                    value.push(field);
                }
                Val::Later => {
                    self.out.extend([0; 4]);
                    value.push(field);
                }
                Val::Data(bytes) => {
                    let pos = data_at + data.len();
                    let offset = self.u32(pos as u32);
                    self.out.extend(offset);
                    value.push(pos);
                    data.extend(bytes);
                    if data.len() % 2 == 1 {
                        data.push(0);
                    }
                }
            }
        }
        let next = self.out.len();
        self.out.extend([0; 4]);
        self.out.extend(data);
        Written { at, value, next }
    }
}

/// An IFD whose only strip is `bytes`, of `compression`.
fn strip_ifd(t: &mut Tiff, compression: u32, bytes: &[u8]) -> Written {
    let w = t.ifd(vec![
        (COMPRESSION, SHORT, 1, Val::N(compression)),
        (STRIP_OFFSETS, LONG, 1, Val::Later),
        (STRIP_BYTE_COUNTS, LONG, 1, Val::N(bytes.len() as u32)),
    ]);
    let at = t.blob(bytes);
    t.set(w.value[1], at);
    w
}

/// IFD1: the 160 by 120 thumb at its 0x0201.
fn thumb_ifd(t: &mut Tiff) -> Written {
    let thumb = jpeg_stub(160, 120);
    let w = t.ifd(vec![
        (JPEG_OFFSET, LONG, 1, Val::Later),
        (JPEG_LENGTH, LONG, 1, Val::N(thumb.len() as u32)),
    ]);
    let at = t.blob(&thumb);
    t.set(w.value[0], at);
    w
}

/// A RAW of the TIFF family holding `jpeg`, a 160 by 120 thumb at IFD1's
/// 0x0201 and an 8000 by 5000 lossless decoy where the maker keeps its raw
/// data, with `orientation` in IFD0.
pub fn tiff_raw(family: Family, jpeg: &[u8], orientation: u16) -> Vec<u8> {
    let decoy = lossless_stub(8000, 5000);
    let o = Val::N(orientation as u32);
    match family {
        // IFD0's strip is the JPEG (compression 6); IFD3's the raw data.
        Family::Cr2 => {
            let mut t = Tiff::new(b"II*\0\x10\0\0\0CR\x02\0\0\0\0\0", false);
            let ifd0 = t.ifd(vec![
                (COMPRESSION, SHORT, 1, Val::N(6)),
                (STRIP_OFFSETS, LONG, 1, Val::Later),
                (ORIENTATION, SHORT, 1, o),
                (STRIP_BYTE_COUNTS, LONG, 1, Val::N(jpeg.len() as u32)),
            ]);
            let at = t.blob(jpeg);
            t.set(ifd0.value[1], at);
            let ifd1 = thumb_ifd(&mut t);
            t.set(ifd0.next, ifd1.at);
            let ifd2 = strip_ifd(&mut t, 1, &[0; 64]);
            t.set(ifd1.next, ifd2.at);
            let ifd3 = strip_ifd(&mut t, 6, &decoy);
            t.set(ifd2.next, ifd3.at);
            t.set(12, ifd3.at);
            t.out
        }
        // SubIFD 0 holds the JPEG at its 0x0201, SubIFD 1 the raw data.
        Family::Nef => {
            let mut t = Tiff::new(b"MM\0*\0\0\0\x08", true);
            let ifd0 = t.ifd(vec![
                (ORIENTATION, SHORT, 1, o),
                (SUB_IFDS, LONG, 2, Val::Data(vec![0; 8])),
            ]);
            let sub0 = t.ifd(vec![
                (JPEG_OFFSET, LONG, 1, Val::Later),
                (JPEG_LENGTH, LONG, 1, Val::N(jpeg.len() as u32)),
            ]);
            let at = t.blob(jpeg);
            t.set(sub0.value[0], at);
            let sub1 = strip_ifd(&mut t, 7, &decoy);
            t.set(ifd0.value[1], sub0.at);
            t.set(ifd0.value[1] + 4, sub1.at);
            let ifd1 = thumb_ifd(&mut t);
            t.set(ifd0.next, ifd1.at);
            t.out
        }
        // IFD0's 0x0201 is the JPEG; SubIFD 0 the raw data.
        Family::Arw => {
            let mut t = Tiff::new(b"II*\0\x08\0\0\0", false);
            let ifd0 = t.ifd(vec![
                (ORIENTATION, SHORT, 1, o),
                (SUB_IFDS, LONG, 1, Val::Later),
                (JPEG_OFFSET, LONG, 1, Val::Later),
                (JPEG_LENGTH, LONG, 1, Val::N(jpeg.len() as u32)),
            ]);
            let at = t.blob(jpeg);
            t.set(ifd0.value[2], at);
            let sub0 = strip_ifd(&mut t, 7, &decoy);
            t.set(ifd0.value[1], sub0.at);
            let ifd1 = thumb_ifd(&mut t);
            t.set(ifd0.next, ifd1.at);
            t.out
        }
        // SubIFD 0 the raw data, SubIFD 1 the JPEG, both compression 7.
        Family::Dng => {
            let mut t = Tiff::new(b"II*\0\x08\0\0\0", false);
            let ifd0 = t.ifd(vec![
                (ORIENTATION, SHORT, 1, o),
                (SUB_IFDS, LONG, 2, Val::Data(vec![0; 8])),
            ]);
            let sub0 = strip_ifd(&mut t, 7, &decoy);
            let sub1 = strip_ifd(&mut t, 7, jpeg);
            t.set(ifd0.value[1], sub0.at);
            t.set(ifd0.value[1] + 4, sub1.at);
            let ifd1 = thumb_ifd(&mut t);
            t.set(ifd0.next, ifd1.at);
            t.out
        }
        // IFD0's strip is the raw data; the Exif IFD's maker note (offsets
        // from its own start) leads by 0x2020 to 0x0101/0x0102.
        Family::Orf => {
            let mut mn = Tiff::new(b"OLYMPUS\0II\x03\0", false);
            let olympus = mn.ifd(vec![(0x2020, IFD, 1, Val::Later)]);
            let settings = mn.ifd(vec![
                (0x0100, LONG, 1, Val::N(1)),
                (0x0101, LONG, 1, Val::Later),
                (0x0102, LONG, 1, Val::N(jpeg.len() as u32)),
            ]);
            mn.set(olympus.value[0], settings.at);
            let at = mn.blob(jpeg);
            mn.set(settings.value[1], at);

            let mut t = Tiff::new(b"IIRO\x08\0\0\0", false);
            let ifd0 = t.ifd(vec![
                (COMPRESSION, SHORT, 1, Val::N(7)),
                (STRIP_OFFSETS, LONG, 1, Val::Later),
                (ORIENTATION, SHORT, 1, o),
                (STRIP_BYTE_COUNTS, LONG, 1, Val::N(decoy.len() as u32)),
                (EXIF_IFD, LONG, 1, Val::Later),
            ]);
            let at = t.blob(&decoy);
            t.set(ifd0.value[1], at);
            let exif = t.ifd(vec![(
                MAKER_NOTE,
                UNDEFINED,
                mn.out.len() as u32,
                Val::Data(mn.out),
            )]);
            t.set(ifd0.value[4], exif.at);
            let ifd1 = thumb_ifd(&mut t);
            t.set(ifd0.next, ifd1.at);
            t.out
        }
        // IFD0's strip is the raw data; the Exif IFD's maker note "AOC\0MM"
        // holds 0x0004/0x0003, offsets from the file's start.
        Family::Pef => {
            let mut t = Tiff::new(b"MM\0*\0\0\0\x08", true);
            let ifd0 = t.ifd(vec![
                (COMPRESSION, SHORT, 1, Val::N(7)),
                (STRIP_OFFSETS, LONG, 1, Val::Later),
                (ORIENTATION, SHORT, 1, o),
                (STRIP_BYTE_COUNTS, LONG, 1, Val::N(decoy.len() as u32)),
                (EXIF_IFD, LONG, 1, Val::Later),
            ]);
            let at = t.blob(&decoy);
            t.set(ifd0.value[1], at);
            let exif = t.ifd(vec![(MAKER_NOTE, UNDEFINED, 0, Val::Later)]);
            t.set(ifd0.value[4], exif.at);
            // The maker note: written in place, its IFD at its start + 6.
            let mut note = Tiff::new(b"AOC\0MM", true);
            note.out.extend([0, 2]);
            for (tag, value) in [(0x0003u16, jpeg.len() as u32), (0x0004, 0)] {
                note.out.extend(tag.to_be_bytes());
                note.out.extend(LONG.to_be_bytes());
                note.out.extend(1u32.to_be_bytes());
                note.out.extend(value.to_be_bytes());
            }
            note.out.extend([0; 4]);
            let m = t.blob(&note.out);
            let start_field = m as usize + 6 + 2 + 12 + 8;
            let length = note.out.len() as u32;
            let count_field = exif.value[0] - 4;
            t.set(count_field, length);
            t.set(exif.value[0], m);
            let at = t.blob(jpeg);
            t.set(start_field, at);
            let ifd1 = thumb_ifd(&mut t);
            t.set(ifd0.next, ifd1.at);
            t.out
        }
        // IFD0's strip is the raw data; SubIFD 0's 0x0201 the JPEG.
        Family::Srw => {
            let mut t = Tiff::new(b"II*\0\x08\0\0\0", false);
            let ifd0 = t.ifd(vec![
                (COMPRESSION, SHORT, 1, Val::N(7)),
                (STRIP_OFFSETS, LONG, 1, Val::Later),
                (ORIENTATION, SHORT, 1, o),
                (STRIP_BYTE_COUNTS, LONG, 1, Val::N(decoy.len() as u32)),
                (SUB_IFDS, LONG, 1, Val::Later),
            ]);
            let at = t.blob(&decoy);
            t.set(ifd0.value[1], at);
            let sub0 = t.ifd(vec![
                (JPEG_OFFSET, LONG, 1, Val::Later),
                (JPEG_LENGTH, LONG, 1, Val::N(jpeg.len() as u32)),
            ]);
            let at = t.blob(jpeg);
            t.set(sub0.value[0], at);
            t.set(ifd0.value[4], sub0.at);
            let ifd1 = thumb_ifd(&mut t);
            t.set(ifd0.next, ifd1.at);
            t.out
        }
        // "IIU\0", IFD0 at 0x18: its strip the raw data, its 0x002E the JPEG.
        Family::Rw2 => {
            let mut header = b"IIU\0\x18\0\0\0".to_vec();
            header.resize(0x18, 0);
            let mut t = Tiff::new(&header, false);
            let ifd0 = t.ifd(vec![
                (
                    RW2_JPEG,
                    UNDEFINED,
                    jpeg.len() as u32,
                    Val::Data(jpeg.to_vec()),
                ),
                (COMPRESSION, SHORT, 1, Val::N(7)),
                (STRIP_OFFSETS, LONG, 1, Val::Later),
                (ORIENTATION, SHORT, 1, o),
                (STRIP_BYTE_COUNTS, LONG, 1, Val::N(decoy.len() as u32)),
            ]);
            let at = t.blob(&decoy);
            t.set(ifd0.value[2], at);
            let ifd1 = thumb_ifd(&mut t);
            t.set(ifd0.next, ifd1.at);
            t.out
        }
    }
}

/// A NEF holding only the lossless decoy, in SubIFD 0.
pub fn no_jpeg() -> Vec<u8> {
    let mut t = Tiff::new(b"MM\0*\0\0\0\x08", true);
    let ifd0 = t.ifd(vec![
        (ORIENTATION, SHORT, 1, Val::N(1)),
        (SUB_IFDS, LONG, 1, Val::Later),
    ]);
    let sub0 = strip_ifd(&mut t, 7, &lossless_stub(8000, 5000));
    t.set(ifd0.value[1], sub0.at);
    t.out
}

/// A TIFF whose IFD0 holds `jpeg` at its 0x0201, whose next IFD is IFD0
/// itself, and whose SubIFD points past the end of the file.
pub fn looped(jpeg: &[u8]) -> Vec<u8> {
    let mut t = Tiff::new(b"II*\0\x08\0\0\0", false);
    let ifd0 = t.ifd(vec![
        (SUB_IFDS, LONG, 1, Val::Later),
        (JPEG_OFFSET, LONG, 1, Val::Later),
        (JPEG_LENGTH, LONG, 1, Val::N(jpeg.len() as u32)),
    ]);
    let at = t.blob(jpeg);
    t.set(ifd0.value[1], at);
    t.set(ifd0.next, ifd0.at);
    let past = t.here() + 1000;
    t.set(ifd0.value[0], past);
    t.out
}

/// A TIFF holding `first` at IFD0's 0x0201 and `second` at IFD1's.
pub fn two_jpegs(first: &[u8], second: &[u8]) -> Vec<u8> {
    let mut t = Tiff::new(b"II*\0\x08\0\0\0", false);
    let mut ifds = Vec::new();
    for jpeg in [first, second] {
        let ifd = t.ifd(vec![
            (JPEG_OFFSET, LONG, 1, Val::Later),
            (JPEG_LENGTH, LONG, 1, Val::N(jpeg.len() as u32)),
        ]);
        let at = t.blob(jpeg);
        t.set(ifd.value[0], at);
        ifds.push(ifd);
    }
    t.set(ifds[0].next, ifds[1].at);
    t.out
}

/// 64 IFDs in a chain, each with 900 SubIFD entries (`0x014A`), every one
/// naming all 64; IFD0 holds `jpeg` at its 0x0201. A walk that acts on each
/// entry reads tens of thousands of times.
pub fn many_subifds(jpeg: &[u8]) -> Vec<u8> {
    const IFDS: u32 = 64;
    const SUBS: u32 = 900;
    let entries = SUBS + 2;
    let ifd_len = 2 + entries * 12 + 4;
    let list_at = 8u32;
    let jpeg_at = list_at + IFDS * 4;
    let first = (jpeg_at + jpeg.len() as u32 + 1) & !1;
    let ifd_at = |k: u32| first + k * ifd_len;
    let mut out = b"II*\0".to_vec();
    out.extend(ifd_at(0).to_le_bytes());
    for k in 0..IFDS {
        out.extend(ifd_at(k).to_le_bytes());
    }
    out.extend(jpeg);
    out.resize(first as usize, 0);
    let entry = |out: &mut Vec<u8>, tag: u16, kind: u16, n: u32, value: u32| {
        out.extend(tag.to_le_bytes());
        out.extend(kind.to_le_bytes());
        out.extend(n.to_le_bytes());
        out.extend(value.to_le_bytes());
    };
    for k in 0..IFDS {
        out.extend((entries as u16).to_le_bytes());
        for _ in 0..SUBS {
            entry(&mut out, SUB_IFDS, LONG, IFDS, list_at);
        }
        entry(&mut out, JPEG_OFFSET, LONG, 1, jpeg_at);
        entry(&mut out, JPEG_LENGTH, LONG, 1, jpeg.len() as u32);
        let next = if k + 1 < IFDS { ifd_at(k + 1) } else { 0 };
        out.extend(next.to_le_bytes());
    }
    out
}

/// An IFD whose 0x0201/0x0202 are `jpeg`, written after it.
fn jpeg_ifd(t: &mut Tiff, jpeg: &[u8]) -> Written {
    let w = t.ifd(vec![
        (JPEG_OFFSET, LONG, 1, Val::Later),
        (JPEG_LENGTH, LONG, 1, Val::N(jpeg.len() as u32)),
    ]);
    let at = t.blob(jpeg);
    t.set(w.value[0], at);
    w
}

/// A TIFF of two candidates: `good`, and a JPEG whose APP0 says it runs on
/// past the end of the file, its last bytes. IFD0 names the damaged one
/// when `damaged_first`, else IFD1 does.
pub fn damaged_beside(good: &[u8], damaged_first: bool) -> Vec<u8> {
    let damaged = [
        0xFF, 0xD8, 0xFF, 0xE0, 0xFF, 0xFF, b'J', b'F', b'I', b'F', 0, 1, 1, 0, 0, 1, 0, 1, 0, 0,
    ];
    let mut t = Tiff::new(b"II*\0\x08\0\0\0", false);
    let ifd0 = t.ifd(vec![
        (JPEG_OFFSET, LONG, 1, Val::Later),
        (JPEG_LENGTH, LONG, 1, Val::Later),
    ]);
    let ifd1 = t.ifd(vec![
        (JPEG_OFFSET, LONG, 1, Val::Later),
        (JPEG_LENGTH, LONG, 1, Val::Later),
    ]);
    t.set(ifd0.next, ifd1.at);
    let good_at = t.blob(good);
    let damaged_at = t.blob(&damaged);
    let (d, g) = if damaged_first {
        (&ifd0, &ifd1)
    } else {
        (&ifd1, &ifd0)
    };
    let (dv, gv) = (d.value.clone(), g.value.clone());
    t.set(dv[0], damaged_at);
    t.set(dv[1], damaged.len() as u32);
    t.set(gv[0], good_at);
    t.set(gv[1], good.len() as u32);
    assert_eq!(t.out.len(), damaged_at as usize + damaged.len());
    t.out
}

/// IFD0 names 64 SubIFDs, then an Exif IFD, then IFD1: 66 children where
/// 63 fit, so SubIFD 63, the Exif IFD and IFD1 (5000 by 4000, 4000 by 3000
/// and 3000 by 2000) are never queued. SubIFD 0's own SubIFD (6000 by 4000)
/// finds no room left either; SubIFDs 1 to 61 are empty, and SubIFD 62, the
/// 64th IFD walked, holds the 1000 by 800 JPEG the walk gives.
pub fn capped() -> Vec<u8> {
    let mut t = Tiff::new(b"II*\0\x08\0\0\0", false);
    let ifd0 = t.ifd(vec![
        (SUB_IFDS, LONG, 64, Val::Data(vec![0; 256])),
        (EXIF_IFD, LONG, 1, Val::Later),
    ]);
    let mut subs = Vec::new();
    let sub0 = t.ifd(vec![(SUB_IFDS, LONG, 1, Val::Later)]);
    let deep = jpeg_ifd(&mut t, &jpeg_stub(6000, 4000));
    t.set(sub0.value[0], deep.at);
    subs.push(sub0.at);
    for _ in 1..62 {
        subs.push(t.ifd(vec![]).at);
    }
    subs.push(jpeg_ifd(&mut t, &jpeg_stub(1000, 800)).at);
    subs.push(jpeg_ifd(&mut t, &jpeg_stub(3000, 2000)).at);
    for (k, at) in subs.iter().enumerate() {
        t.set(ifd0.value[0] + 4 * k, *at);
    }
    let exif = jpeg_ifd(&mut t, &jpeg_stub(4000, 3000));
    t.set(ifd0.value[1], exif.at);
    let ifd1 = jpeg_ifd(&mut t, &jpeg_stub(5000, 4000));
    t.set(ifd0.next, ifd1.at);
    t.out
}

// --- CR3 ---------------------------------------------------------------------

const CANON_UUID: [u8; 16] = [
    0x85, 0xc0, 0xb6, 0x87, 0x82, 0x0f, 0x11, 0xe0, 0x81, 0x11, 0xf4, 0xce, 0x46, 0x2b, 0x6a, 0x48,
];
const PRVW_UUID: [u8; 16] = [
    0xea, 0xf4, 0x2b, 0x5e, 0x1c, 0x98, 0x4b, 0x88, 0xb9, 0xfb, 0xb7, 0xdc, 0x40, 0x6e, 0x4d, 0x16,
];

/// An ISO box: its size (u32, big-endian), its type, then `parts`.
pub fn iso_box(kind: &[u8; 4], parts: &[&[u8]]) -> Vec<u8> {
    let body = parts.concat();
    let mut out = ((8 + body.len()) as u32).to_be_bytes().to_vec();
    out.extend(kind);
    out.extend(body);
    out
}

/// A CR3, laid out as Canon lays one out and byte for byte as `lk-web`'s
/// `cr3` builder: `ftyp` "crx "; `moov` holding Canon's `uuid` (its `CMT1` a
/// TIFF whose IFD0 has `orientation`, none for 0) and one `trak` whose `stbl`
/// has `stsz` and `co64` naming `full` as its first sample; the PRVW `uuid`
/// holding `prvw`; then `mdat` with `full`.
pub fn cr3(full: &[u8], prvw: &[u8], orientation: u16) -> Vec<u8> {
    cr3_behind_free_boxes(full, prvw, orientation, 0)
}

/// `cr3` with `free` empty `free` boxes between `ftyp` and `moov`.
pub fn cr3_behind_free_boxes(full: &[u8], prvw: &[u8], orientation: u16, free: usize) -> Vec<u8> {
    let free = iso_box(b"free", &[]).repeat(free);
    let ftyp = iso_box(b"ftyp", &[b"crx ", &1u32.to_be_bytes(), b"crx isom"]);
    let mut entries = vec![
        (0x0100, SHORT, 1, Val::N(6000)),
        (0x0101, SHORT, 1, Val::N(4000)),
    ];
    if orientation != 0 {
        entries.push((ORIENTATION, SHORT, 1, Val::N(orientation as u32)));
    }
    let mut cmt1 = Tiff::new(b"II*\0\x08\0\0\0", false);
    cmt1.ifd(entries);
    let canon = iso_box(
        b"uuid",
        &[
            &CANON_UUID,
            &iso_box(b"CNCV", &[b"CanonCR3_001/00.09.00/00.00.00"]),
            &iso_box(b"CMT1", &[&cmt1.out]),
        ],
    );
    let moov = |offset: u64| {
        let stsd = iso_box(
            b"stsd",
            &[
                &0u32.to_be_bytes(),
                &1u32.to_be_bytes(),
                &iso_box(b"CRAW", &[&[0; 78]]),
            ],
        );
        let stsz = iso_box(
            b"stsz",
            &[
                &[0; 4],
                &0u32.to_be_bytes(),
                &1u32.to_be_bytes(),
                &(full.len() as u32).to_be_bytes(),
            ],
        );
        let co64 = iso_box(
            b"co64",
            &[&[0; 4], &1u32.to_be_bytes(), &offset.to_be_bytes()],
        );
        let tkhd = iso_box(b"tkhd", &[&[0; 84]]);
        let stbl = iso_box(b"stbl", &[&stsd, &stsz, &co64]);
        let mdia = iso_box(b"mdia", &[&iso_box(b"minf", &[&stbl])]);
        iso_box(b"moov", &[&canon, &iso_box(b"trak", &[&tkhd, &mdia])])
    };
    let prvw_box = iso_box(
        b"PRVW",
        &[
            &[0; 4],
            &1u16.to_be_bytes(),
            &[0; 4], // its width and height, which the search never reads
            &1u16.to_be_bytes(),
            &(prvw.len() as u32).to_be_bytes(),
            prvw,
        ],
    );
    let prvw_uuid = iso_box(
        b"uuid",
        &[
            &PRVW_UUID,
            &0u32.to_be_bytes(),
            &1u32.to_be_bytes(),
            &prvw_box,
        ],
    );
    let before = ftyp.len() + free.len() + moov(0).len() + prvw_uuid.len();
    let mdat = iso_box(b"mdat", &[full]);
    [ftyp, free, moov(before as u64 + 8), prvw_uuid, mdat].concat()
}
