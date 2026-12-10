//! Pictures for the image tests, made with `vips` in a temporary directory.
//! Nothing is downloaded: the kept files are `tests/fixtures/animated.webp`
//! and `tests/fixtures/hevc.heic`. The tools are those of `LK_TRANSCODER_TOOLS`
//! when it is set (the pinned Windows builds the workflows fetch), else those
//! on the path.

#![allow(dead_code)]

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};

use engine::tools::Tools;
use tempfile::TempDir;

pub const CAMERA: &str = "Lightkeeper Test Camera";

const MISSING: &str = "install libvips: brew install vips";

/// The tools the tests run: `in_dir($LK_TRANSCODER_TOOLS)`, else the path's.
pub fn tools() -> Tools {
    Tools::from_env()
}

/// Held by the tests of one binary that encode, for their whole length. The
/// tests of a binary run at once, and on a small machine (a Windows runner
/// has four cores) one test's encodes eat another's time bound: a test
/// whose bound must mean what it says takes the lock `alone`, and no other
/// test that encodes runs beside it. Light tests take nothing.
static ENCODES: tokio::sync::RwLock<()> = tokio::sync::RwLock::const_new(());

/// For a test that encodes and may run beside others that do.
pub async fn heavy() -> tokio::sync::RwLockReadGuard<'static, ()> {
    ENCODES.read().await
}

/// For a test that encodes, or measures a time, with no other test that
/// encodes running beside it.
pub async fn alone() -> tokio::sync::RwLockWriteGuard<'static, ()> {
    ENCODES.write().await
}

/// The command lines of this process's children that hold every one of
/// `needles`. On Unix from `ps`, on Windows from `Win32_Process` (PowerShell);
/// neither reads a pattern as anything but plain text.
pub fn children(needles: &[&str]) -> Vec<String> {
    let me = std::process::id();
    let lines: Vec<String> = if cfg!(windows) {
        let query = format!(
            "Get-CimInstance Win32_Process -Filter 'ParentProcessId={me}' | ForEach-Object {{ $_.CommandLine }}"
        );
        let out = Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command", &query])
            .output()
            .expect("powershell");
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .map(str::to_owned)
            .collect()
    } else {
        let out = Command::new("ps")
            .args(["-A", "-o", "ppid=,command="])
            .output()
            .expect("ps");
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .filter_map(|line| {
                let (ppid, command) = line.trim_start().split_once(' ')?;
                (ppid.parse() == Ok(me)).then(|| command.trim().to_owned())
            })
            .collect()
    };
    lines
        .into_iter()
        .filter(|line| needles.iter().all(|needle| line.contains(needle)))
        .collect()
}

/// A program of the test's own in `dir`, named `name` with the system's
/// extension, that prints `says` and ends with 0 whatever it is given.
pub fn stand_in(dir: &Path, name: &str, says: &str) -> PathBuf {
    let program = dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
    stand_in_at(&program, says, "", 0);
    program
}

/// A program of the test's own at `program` that prints `stdout`, then
/// `stderr` on its error output, and ends with `code`, whatever it is given.
/// It is built with `rustc`, which every machine that builds the tests has,
/// so it is a real program on each system and no shell is involved.
pub fn stand_in_at(program: &Path, stdout: &str, stderr: &str, code: i32) {
    build_stand_in(
        program,
        &format!(
            "fn main() {{\n    print!(\"{{}}\", {stdout:?});\n    eprint!(\"{{}}\", {stderr:?});\n    std::process::exit({code});\n}}\n"
        ),
    );
}

/// What a stand-in of `stand_in_answering` does when one of its arguments
/// is `word`: waits `wait_secs` seconds, prints `stderr` on its error output
/// and ends with `code`.
pub struct Answer<'a> {
    pub word: &'a str,
    pub stderr: &'a str,
    pub code: i32,
    pub wait_secs: u64,
}

/// A program of the test's own at `program` that answers by its arguments:
/// the first of `answers` whose word is one of them; given none, it ends
/// with 1 and says nothing. Built with `rustc`, as `stand_in_at`.
pub fn stand_in_answering(program: &Path, answers: &[Answer]) {
    let mut main = String::from(
        "fn main() {\n    let args: Vec<String> = std::env::args().collect();\n    let has = |w: &str| args.iter().any(|a| a == w);\n",
    );
    for a in answers {
        main.push_str(&format!(
            "    if has({:?}) {{\n        std::thread::sleep(std::time::Duration::from_secs({}));\n        eprint!(\"{{}}\", {:?});\n        std::process::exit({});\n    }}\n",
            a.word, a.wait_secs, a.stderr, a.code
        ));
    }
    main.push_str("    std::process::exit(1);\n}\n");
    build_stand_in(program, &main);
}

/// A program of the test's own at `program` that answers a call with
/// `-protocols` by printing `listing`, and hands every other call to `real`:
/// its arguments, its output and its exit code as they are. An FFmpeg that
/// reads no `https`, and makes pictures all the same. Built with `rustc`, as
/// `stand_in_at`.
pub fn passing_on(program: &Path, real: &Path, listing: &str) {
    build_stand_in(
        program,
        &format!(
            "fn main() {{\n    let args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();\n    if args.iter().any(|a| a == \"-protocols\") {{\n        print!(\"{{}}\", {listing:?});\n        return;\n    }}\n    let status = std::process::Command::new({real:?}).args(&args).status().expect(\"the real tool\");\n    std::process::exit(status.code().unwrap_or(1));\n}}\n",
            real = real.to_string_lossy()
        ),
    );
}

fn build_stand_in(program: &Path, main_rs: &str) {
    let source = tempfile::tempdir().expect("a temporary directory");
    let main = source.path().join("main.rs");
    std::fs::write(&main, main_rs).expect("written");
    let out = Command::new("rustc")
        .arg("--edition=2024")
        .arg("-o")
        .arg(program)
        .arg(&main)
        .output()
        .expect("rustc, which builds the tests, on the path");
    assert!(
        out.status.success(),
        "rustc {main:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

pub struct Pictures {
    dir: TempDir,
    next: AtomicU32,
}

impl Pictures {
    pub fn new() -> Pictures {
        Pictures::new_in(&std::env::temp_dir())
    }

    pub fn new_in(parent: &Path) -> Pictures {
        let tools = tools();
        for tool in [&tools.vips, &tools.vipsheader] {
            let found = Command::new(tool)
                .arg("--version")
                .output()
                .is_ok_and(|o| o.status.success());
            assert!(found, "{MISSING}");
        }
        Pictures {
            dir: tempfile::tempdir_in(parent).expect("a temporary directory"),
            next: AtomicU32::new(0),
        }
    }

    pub fn dir(&self) -> &Path {
        self.dir.path()
    }

    /// A new, empty directory inside this one.
    pub fn subdir(&self, name: &str) -> PathBuf {
        let path = self.dir.path().join(name);
        std::fs::create_dir_all(&path).expect("a directory");
        path
    }

    fn name(&self, ext: &str) -> PathBuf {
        let n = self.next.fetch_add(1, Ordering::Relaxed);
        self.dir.path().join(format!("p{n}.{ext}"))
    }

    /// Three bands of 8-bit sRGB with one colour, as a `.v` file.
    fn colour(&self, w: u32, h: u32, rgb: [u8; 3]) -> PathBuf {
        let black = self.name("v");
        vips(&[
            "black",
            s(&black),
            &w.to_string(),
            &h.to_string(),
            "--bands",
            "3",
        ]);
        let tinted = self.name("v");
        let add = format!("{} {} {}", rgb[0], rgb[1], rgb[2]);
        vips(&["linear", s(&black), s(&tinted), "1 1 1", &add, "--uchar"]);
        let out = self.name("v");
        vips(&["copy", s(&tinted), s(&out), "--interpretation", "srgb"]);
        out
    }

    /// Gaussian noise in three bands, 8-bit sRGB, as a `.v` file.
    fn noise(&self, w: u32, h: u32) -> PathBuf {
        let one = self.name("v");
        let (w, h) = (w.to_string(), h.to_string());
        vips(&[
            "gaussnoise",
            s(&one),
            &w,
            &h,
            "--mean",
            "128",
            "--sigma",
            "60",
        ]);
        let three = self.name("v");
        vips_in(
            self.dir.path(),
            &["bandjoin", &image_list(&[&one, &one, &one]), s(&three)],
        );
        let bytes = self.name("v");
        vips(&["cast", s(&three), s(&bytes), "uchar"]);
        let out = self.name("v");
        vips(&["copy", s(&bytes), s(&out), "--interpretation", "srgb"]);
        out
    }

    /// A JPEG of Gaussian noise, which no codec compresses well.
    pub fn photo(&self, w: u32, h: u32) -> PathBuf {
        let v = self.noise(w, h);
        let out = self.name("jpg");
        vips(&["copy", s(&v), &format!("{}[Q=95]", s(&out))]);
        out
    }

    /// A PNG of one colour.
    pub fn flat(&self, w: u32, h: u32) -> PathBuf {
        let v = self.colour(w, h, [200, 120, 40]);
        let out = self.name("png");
        vips(&["copy", s(&v), s(&out)]);
        out
    }

    /// The JPEG `file` with the Display P3 profile libvips holds embedded, the
    /// pixels untouched.
    pub fn with_p3(&self, file: &Path) -> PathBuf {
        let out = self.name("jpg");
        vips(&[
            "copy",
            s(file),
            &format!("{}[Q=95,profile=p3,keep=icc]", s(&out)),
        ]);
        out
    }

    /// The JPEG `file` with an EXIF block that holds orientation `n` and the
    /// camera model `CAMERA`. Its colour profile is kept.
    pub fn with_orientation(&self, file: &Path, n: u16) -> PathBuf {
        let bare = self.name("jpg");
        vips(&["copy", s(file), &format!("{}[Q=95,keep=icc]", s(&bare))]);
        let jpeg = std::fs::read(&bare).expect("the JPEG");
        assert_eq!(&jpeg[..2], b"\xff\xd8", "a JPEG starts with SOI");
        let mut out = jpeg[..2].to_vec();
        out.extend_from_slice(&exif_segment(n, CAMERA));
        out.extend_from_slice(&jpeg[2..]);
        let path = self.name("jpg");
        std::fs::write(&path, out).expect("written");
        path
    }

    /// As `with_orientation`, with the EXIF a camera writes: the model, the
    /// orientation `n`, the time it was taken and where (`camera_exif`).
    // Named for where such a file comes from, not a conversion.
    #[allow(clippy::wrong_self_convention)]
    pub fn from_a_camera(&self, file: &Path, n: u16) -> PathBuf {
        let bare = self.name("jpg");
        vips(&["copy", s(file), &format!("{}[Q=95,keep=icc]", s(&bare))]);
        let jpeg = std::fs::read(&bare).expect("the JPEG");
        assert_eq!(&jpeg[..2], b"\xff\xd8", "a JPEG starts with SOI");
        let mut out = jpeg[..2].to_vec();
        out.extend_from_slice(&camera_exif(n));
        out.extend_from_slice(&jpeg[2..]);
        let path = self.name("jpg");
        std::fs::write(&path, out).expect("written");
        path
    }

    /// A JPEG whose three bands are `x × 255 ÷ (w − 1)`: dark on the left,
    /// light on the right.
    pub fn ramp(&self, w: u32, h: u32) -> PathBuf {
        let xy = self.name("v");
        vips(&["xyz", s(&xy), &w.to_string(), &h.to_string()]);
        let x = self.name("v");
        vips(&["extract_band", s(&xy), s(&x), "0"]);
        let scale = 255.0 / f64::from(w.max(2) - 1);
        let grey = self.name("v");
        vips(&[
            "linear",
            s(&x),
            s(&grey),
            &scale.to_string(),
            "0",
            "--uchar",
        ]);
        let three = self.name("v");
        vips_in(
            self.dir.path(),
            &["bandjoin", &image_list(&[&grey, &grey, &grey]), s(&three)],
        );
        let rgb = self.name("v");
        vips(&["copy", s(&three), s(&rgb), "--interpretation", "srgb"]);
        let out = self.name("jpg");
        vips(&["copy", s(&rgb), &format!("{}[Q=95]", s(&out))]);
        out
    }

    /// A grey JPEG with a red block of an eighth of each side at its top
    /// left, so a test can tell which way a picture was turned.
    pub fn marked(&self, w: u32, h: u32) -> PathBuf {
        let grey = self.colour(w, h, [128, 128, 128]);
        // `draw_rect` draws into the `.v` file where it is.
        vips(&[
            "draw_rect",
            s(&grey),
            "255 0 0",
            "0",
            "0",
            &(w / 8).to_string(),
            &(h / 8).to_string(),
            "--fill",
        ]);
        let out = self.name("jpg");
        vips(&["copy", s(&grey), &format!("{}[Q=95]", s(&out))]);
        out
    }

    /// A PNG with transparency: the left half is clear, the right half opaque.
    pub fn with_alpha(&self, w: u32, h: u32) -> PathBuf {
        let rgb = self.colour(w, h, [20, 90, 160]);
        let xy = self.name("v");
        vips(&["xyz", s(&xy), &w.to_string(), &h.to_string()]);
        let x = self.name("v");
        vips(&["extract_band", s(&xy), s(&x), "0"]);
        let alpha = self.name("v");
        vips(&[
            "relational_const",
            s(&x),
            s(&alpha),
            "moreeq",
            &(w / 2).to_string(),
        ]);
        let out = self.name("png");
        vips_in(
            self.dir.path(),
            &["bandjoin", &image_list(&[&rgb, &alpha]), s(&out)],
        );
        out
    }

    /// A CMYK JPEG.
    pub fn cmyk(&self, w: u32, h: u32) -> PathBuf {
        let v = self.noise(w, h);
        let out = self.name("jpg");
        vips(&["icc_export", s(&v), s(&out), "--output-profile", "cmyk"]);
        out
    }

    /// A PNG of 16 bits a sample.
    pub fn sixteen_bit(&self, w: u32, h: u32) -> PathBuf {
        let v = self.noise(w, h);
        let wide = self.name("v");
        vips(&["linear", s(&v), s(&wide), "257", "0"]);
        let short = self.name("v");
        vips(&["cast", s(&wide), s(&short), "ushort"]);
        let out = self.name("png");
        vips(&["copy", s(&short), s(&out), "--interpretation", "rgb16"]);
        out
    }

    pub fn gif(&self, w: u32, h: u32) -> PathBuf {
        let v = self.colour(w, h, [10, 200, 30]);
        let out = self.name("gif");
        vips(&["copy", s(&v), s(&out)]);
        out
    }

    /// A GIF of five frames of `testsrc2`, 40 by 30, made by `ffmpeg`
    /// alone (no `Clips`, so no `zscale` is needed).
    pub fn animated_gif(&self) -> PathBuf {
        let out = self.name("gif");
        let ran = Command::new(tools().ffmpeg)
            .args(["-nostdin", "-v", "error", "-y", "-f", "lavfi", "-i"])
            .args(["testsrc2=size=40x30:rate=5", "-frames:v", "5", "-f", "gif"])
            .arg(&out)
            .output()
            .expect("install FFmpeg: brew install ffmpeg");
        assert!(
            ran.status.success(),
            "ffmpeg: {}",
            String::from_utf8_lossy(&ran.stderr)
        );
        out
    }

    /// A PNG of one colour whose text chunk holds forged header lines: under
    /// `vipsheader -a` they come before the real `orientation` and say 6.
    pub fn forged(&self, w: u32, h: u32) -> PathBuf {
        let png = std::fs::read(self.flat(w, h)).expect("the PNG");
        // The signature (8) and IHDR (length, type, 13 bytes, CRC) come first.
        let after_ihdr = 8 + 4 + 4 + 13 + 4;
        assert_eq!(&png[12..16], b"IHDR");
        let data = b"aaa\0x\norientation: 6\nwidth: 9\nvips-loader: jpegload";
        let mut chunk = (data.len() as u32).to_be_bytes().to_vec();
        let mut typed = b"tEXt".to_vec();
        typed.extend_from_slice(data);
        chunk.extend_from_slice(&typed);
        chunk.extend_from_slice(&crc32(&typed).to_be_bytes());
        let mut out = png[..after_ihdr].to_vec();
        out.extend_from_slice(&chunk);
        out.extend_from_slice(&png[after_ihdr..]);
        let path = self.name("png");
        std::fs::write(&path, out).expect("written");
        path
    }

    /// An Ultra HDR JPEG (a JPEG with a gain map), saved by `uhdrsave` from scRGB.
    pub fn ultra_hdr(&self, w: u32, h: u32) -> PathBuf {
        let v = self.noise(w, h);
        let linear = self.name("v");
        vips(&["colourspace", s(&v), s(&linear), "scrgb"]);
        let out = self.name("jpg");
        vips(&["uhdrsave", s(&linear), s(&out)]);
        out
    }

    /// A copy of the HEIF image compressed with HEVC (not AVIF), 64 by 48,
    /// kept under `tests/fixtures/`: the pinned Windows libvips has no HEVC
    /// encoder to make one.
    pub fn heic(&self) -> PathBuf {
        let kept = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/hevc.heic");
        let out = self.name("heic");
        std::fs::copy(kept, &out).expect("the fixture");
        out
    }

    /// A copy of the small animated WebP kept under `tests/fixtures/`.
    pub fn animated(&self) -> PathBuf {
        let kept = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/animated.webp");
        let out = self.name("webp");
        std::fs::copy(kept, &out).expect("the fixture");
        out
    }

    /// A PNG of 69 bytes whose header says it is `w` by `h` pixels: its data
    /// is eight bytes of nothing, which `vipsheader` never reads.
    pub fn claims(&self, w: u32, h: u32) -> PathBuf {
        let chunk = |kind: &[u8], data: &[u8]| {
            let mut typed = kind.to_vec();
            typed.extend_from_slice(data);
            let mut out = (data.len() as u32).to_be_bytes().to_vec();
            out.extend_from_slice(&typed);
            out.extend_from_slice(&crc32(&typed).to_be_bytes());
            out
        };
        // Width, height, 8 bits, grey, then the default methods.
        let mut ihdr = w.to_be_bytes().to_vec();
        ihdr.extend_from_slice(&h.to_be_bytes());
        ihdr.extend_from_slice(&[8, 0, 0, 0, 0]);
        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        png.extend(chunk(b"IHDR", &ihdr));
        png.extend(chunk(b"IDAT", &[0; 8]));
        png.extend(chunk(b"IEND", &[]));
        let path = self.name("png");
        std::fs::write(&path, png).expect("written");
        path
    }

    /// `file` saved in libvips's own `.v` format, which keeps the fields of
    /// the picture it was made from: its `vips-loader` says `jpegload`.
    pub fn saved_as_vips(&self, file: &Path) -> PathBuf {
        let out = self.name("v");
        vips(&["copy", s(file), s(&out)]);
        out
    }

    pub fn file(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.dir.path().join(name);
        std::fs::write(&path, bytes).expect("written");
        path
    }
}

/// The CRC of a PNG chunk (ISO 3309, as zlib computes it).
fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &b in bytes {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = if crc & 1 == 1 {
                (crc >> 1) ^ 0xedb8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

fn s(path: &Path) -> &str {
    path.to_str().expect("a temporary path in UTF-8")
}

/// An image-array argument of `vips`: the files in one string, split at the
/// spaces, so a path with a space (a Windows profile named "First Last")
/// cannot be in it. The files are named by their names alone, and `vips_in`
/// runs `vips` in their directory.
fn image_list(paths: &[&Path]) -> String {
    paths
        .iter()
        .map(|path| {
            let name = path.file_name().expect("a file").to_str().expect("UTF-8");
            assert!(!name.contains(' '), "{name}");
            name.to_owned()
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// `vips` run in `dir`, where the files of an `image_list` are.
fn vips_in(dir: &Path, args: &[&str]) {
    let out = Command::new(tools().vips)
        .args(args)
        .current_dir(dir)
        .output()
        .expect(MISSING);
    assert!(
        out.status.success(),
        "vips {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn vips(args: &[&str]) {
    let out = Command::new(tools().vips)
        .args(args)
        .output()
        .expect(MISSING);
    assert!(
        out.status.success(),
        "vips {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// `vipsheader -a file` as a map of name to value.
pub fn header(file: &Path) -> HashMap<String, String> {
    let out = Command::new(tools().vipsheader)
        .arg("-a")
        .arg(file)
        .output()
        .expect(MISSING);
    assert!(
        out.status.success(),
        "vipsheader {file:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let mut fields = HashMap::new();
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        if let Some((name, value)) = line.split_once(": ") {
            fields
                .entry(name.to_owned())
                .or_insert_with(|| value.trim().to_owned());
        }
    }
    fields
}

pub fn pixel(file: &Path, x: u32, y: u32) -> Vec<f64> {
    let out = Command::new(tools().vips)
        .args(["getpoint", s(file), &x.to_string(), &y.to_string()])
        .output()
        .expect(MISSING);
    assert!(out.status.success(), "getpoint {file:?}");
    String::from_utf8_lossy(&out.stdout)
        .split_whitespace()
        .map(|v| v.parse().expect("a number"))
        .collect()
}

pub fn profile_description(file: &Path) -> String {
    let out = Command::new(tools().vipsheader)
        .args(["-f", "icc-profile-data"])
        .arg(file)
        .output()
        .expect(MISSING);
    assert!(out.status.success(), "{file:?} has no profile");
    let icc = base64(String::from_utf8_lossy(&out.stdout).trim());
    icc_description(&icc)
}

fn base64(text: &str) -> Vec<u8> {
    let value = |c: u8| -> Option<u32> {
        Some(match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        } as u32)
    };
    let mut out = Vec::new();
    let (mut acc, mut bits) = (0u32, 0);
    for v in text.bytes().filter_map(value) {
        acc = (acc << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    out
}

fn be32(b: &[u8], at: usize) -> usize {
    u32::from_be_bytes(b[at..at + 4].try_into().unwrap()) as usize
}

/// The `desc` tag of an ICC profile: `desc` (version 2) or `mluc` (version 4).
fn icc_description(icc: &[u8]) -> String {
    let count = be32(icc, 128);
    for i in 0..count {
        let entry = 132 + i * 12;
        if &icc[entry..entry + 4] != b"desc" {
            continue;
        }
        let at = be32(icc, entry + 4);
        return match &icc[at..at + 4] {
            b"desc" => {
                let len = be32(icc, at + 8);
                String::from_utf8_lossy(&icc[at + 12..at + 12 + len])
                    .trim_end_matches('\0')
                    .to_owned()
            }
            b"mluc" => {
                let len = be32(icc, at + 20);
                let off = be32(icc, at + 24);
                let units: Vec<u16> = icc[at + off..at + off + len]
                    .chunks(2)
                    .map(|c| u16::from_be_bytes([c[0], c[1]]))
                    .collect();
                String::from_utf16_lossy(&units)
            }
            other => panic!("a desc tag of type {other:?}"),
        };
    }
    panic!("the profile has no description");
}

/// A JPEG APP1 segment of EXIF: IFD0 with the camera model and the orientation.
fn exif_segment(orientation: u16, model: &str) -> Vec<u8> {
    let mut model = model.as_bytes().to_vec();
    model.push(0);
    let entries = 2u16;
    let data_at = 8 + 2 + 12 * entries as u32 + 4;
    let mut tiff = b"II*\0".to_vec();
    tiff.extend_from_slice(&8u32.to_le_bytes());
    tiff.extend_from_slice(&entries.to_le_bytes());
    // 0x0110 Model, ASCII, stored after the IFD.
    tiff.extend_from_slice(&0x0110u16.to_le_bytes());
    tiff.extend_from_slice(&2u16.to_le_bytes());
    tiff.extend_from_slice(&(model.len() as u32).to_le_bytes());
    tiff.extend_from_slice(&data_at.to_le_bytes());
    // 0x0112 Orientation, SHORT, held in the entry.
    tiff.extend_from_slice(&0x0112u16.to_le_bytes());
    tiff.extend_from_slice(&3u16.to_le_bytes());
    tiff.extend_from_slice(&1u32.to_le_bytes());
    tiff.extend_from_slice(&orientation.to_le_bytes());
    tiff.extend_from_slice(&[0, 0]);
    tiff.extend_from_slice(&0u32.to_le_bytes());
    tiff.extend_from_slice(&model);

    let mut body = b"Exif\0\0".to_vec();
    body.extend_from_slice(&tiff);
    let mut segment = vec![0xff, 0xe1];
    segment.extend_from_slice(&((body.len() + 2) as u16).to_be_bytes());
    segment.extend_from_slice(&body);
    segment
}

/// One IFD of little-endian TIFF: its entries (tag, type, count, value
/// bytes), sorted by tag. A value of more than four bytes goes into `data`,
/// at `data_at` onwards, and the entry holds its offset. Answers the IFD's
/// bytes and the data's; `next` is the offset of the IFD that follows it.
fn ifd(entries: &[(u16, u16, u32, Vec<u8>)], at: u32, next: u32) -> (Vec<u8>, Vec<u8>) {
    let mut data_at = at + 2 + 12 * entries.len() as u32 + 4;
    let mut table = (entries.len() as u16).to_le_bytes().to_vec();
    let mut data = Vec::new();
    for (tag, kind, count, value) in entries {
        table.extend_from_slice(&tag.to_le_bytes());
        table.extend_from_slice(&kind.to_le_bytes());
        table.extend_from_slice(&count.to_le_bytes());
        if value.len() <= 4 {
            let mut inline = value.clone();
            inline.resize(4, 0);
            table.extend_from_slice(&inline);
        } else {
            table.extend_from_slice(&data_at.to_le_bytes());
            data.extend_from_slice(value);
            if value.len() % 2 == 1 {
                data.push(0);
            }
            data_at += value.len().next_multiple_of(2) as u32;
        }
    }
    table.extend_from_slice(&next.to_le_bytes());
    (table, data)
}

/// A JPEG APP1 segment of EXIF as a camera writes it: IFD0 with `Model`
/// (`CAMERA`), `Orientation` `n`, `DateTime` 2024:05:06 07:08:09 and the
/// pointer to a GPS IFD with `GPSLatitudeRef` N and `GPSLatitude` 51° 30′ 0″.
fn camera_exif(orientation: u16) -> Vec<u8> {
    let text = |t: &str| {
        let mut b = t.as_bytes().to_vec();
        b.push(0);
        b
    };
    let model = text(CAMERA);
    let time = text("2024:05:06 07:08:09");
    let ifd0_len = |gps_at: u32| {
        ifd(
            &[
                (0x0110, 2, model.len() as u32, model.clone()),
                (0x0112, 3, 1, orientation.to_le_bytes().to_vec()),
                (0x0132, 2, time.len() as u32, time.clone()),
                (0x8825, 4, 1, gps_at.to_le_bytes().to_vec()),
            ],
            8,
            0,
        )
    };
    let (table, data) = ifd0_len(0);
    let gps_at = 8 + (table.len() + data.len()) as u32;
    let (table, data) = ifd0_len(gps_at);
    let mut latitude = Vec::new();
    for (n, d) in [(51u32, 1u32), (30, 1), (0, 1)] {
        latitude.extend_from_slice(&n.to_le_bytes());
        latitude.extend_from_slice(&d.to_le_bytes());
    }
    let (gps_table, gps_data) = ifd(
        &[(0x0001, 2, 2, text("N")), (0x0002, 5, 3, latitude)],
        gps_at,
        0,
    );

    let mut tiff = b"II*\0".to_vec();
    tiff.extend_from_slice(&8u32.to_le_bytes());
    tiff.extend_from_slice(&table);
    tiff.extend_from_slice(&data);
    tiff.extend_from_slice(&gps_table);
    tiff.extend_from_slice(&gps_data);

    let mut body = b"Exif\0\0".to_vec();
    body.extend_from_slice(&tiff);
    let mut segment = vec![0xff, 0xe1];
    segment.extend_from_slice(&((body.len() + 2) as u16).to_be_bytes());
    segment.extend_from_slice(&body);
    segment
}
