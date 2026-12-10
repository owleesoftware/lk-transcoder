//! The image job: an original resized with libvips inside a recipe's two side
//! limits and under its byte limit.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

use tokio_util::sync::CancellationToken;

use crate::api::{ImageFormat, ImageSettings, Metadata};
use crate::error::JobError;
use crate::picture::{decode_heic, decoded_heic, file_is_hevc_heif, heic_sides};
use crate::settings::JobLimits;
use crate::size::fit;
use crate::tools::{Tools, last_line, run};

const UNREADABLE: &str = "not an image the app can read";
/// `uhdrload` reads a JPEG with an Ultra HDR gain map: it is a JPEG. A GIF
/// is its first frame: `vips thumbnail` reads page 0.
const ACCEPTED: [&str; 6] = [
    "jpegload", "uhdrload", "pngload", "webpload", "tiffload", "gifload",
];
const TOP_QUALITY: u8 = 90;
const FLOOR_QUALITY: u8 = 60;

/// What `vipsheader` says of a file, as stored: orientation 1 when there is no tag.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageFacts {
    pub loader: String,
    pub width: u32,
    pub height: u32,
    pub orientation: u8,
}

impl ImageFacts {
    /// Orientations 5 to 8 turn the picture a quarter: its sides swap when displayed.
    fn turned(&self) -> bool {
        (5..=8).contains(&self.orientation)
    }

    fn displayed(&self) -> (u32, u32) {
        if self.turned() {
            (self.height, self.width)
        } else {
            (self.width, self.height)
        }
    }
}

/// The result: width and height as displayed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Made {
    pub path: PathBuf,
    pub size: u64,
    pub content_type: &'static str,
    pub width: u32,
    pub height: u32,
    /// What encoded a video; none for an image.
    pub encoder: Option<crate::video::Encoder>,
}

/// libvips reads options from square brackets at the end of a file name, so a
/// file whose name ends in `]` cannot be named to it: `make_image` links such a
/// source into `work` first. A relative path is given a `./` so that it is never
/// taken for an option.
fn vips_arg(path: &Path) -> OsString {
    if path.is_relative() {
        Path::new(".").join(path).into_os_string()
    } else {
        path.as_os_str().to_owned()
    }
}

fn ends_in_bracket(path: &Path) -> bool {
    path.as_os_str().to_string_lossy().ends_with(']')
}

/// The first bytes of libvips's own `.v` format, in either byte order.
const VIPS_MAGIC: [[u8; 4]; 2] = [[0xb6, 0xa6, 0xf2, 0x08], [0x08, 0xf2, 0xa6, 0xb6]];

/// Whether `file` is in libvips's own format. Such a file keeps the fields of
/// the picture it was saved from, `vips-loader` among them, so it can pass
/// for any loader: it is refused before a tool reads it. A file that cannot
/// be read here is left to the tools to refuse.
fn in_vips_format(file: &Path) -> bool {
    use std::io::Read;
    let mut start = [0u8; 4];
    std::fs::File::open(file)
        .and_then(|mut f| f.read_exact(&mut start))
        .is_ok_and(|()| VIPS_MAGIC.contains(&start))
}

/// The facts come from `vipsheader -f <field>`, one field a run: a value is one
/// line, so no metadata of the file (which may hold newlines) can pass for a
/// field, as it could in the listing of `vipsheader -a`.
/// Each run may take `limit`, or as long as it takes without one.
pub async fn read_facts(
    tools: &Tools,
    file: &Path,
    cancel: &CancellationToken,
    limit: Option<Duration>,
) -> Result<ImageFacts, JobError> {
    let unreadable = || JobError::Unsupported(UNREADABLE.to_owned());
    if in_vips_format(file) {
        return Err(unreadable());
    }
    let number = |value: Option<String>| -> Result<Option<u32>, JobError> {
        value
            .map(|v| v.parse::<u32>().map_err(|_| unreadable()))
            .transpose()
    };

    let field = |name| field(tools, file, name, cancel, limit);
    let loader = field("vips-loader").await?.ok_or_else(unreadable)?;
    let accepted = ACCEPTED.contains(&loader.as_str())
        || (loader == "heifload" && field("heif-compression").await?.as_deref() == Some("av1"));
    if !accepted {
        return Err(JobError::Unsupported(format!(
            "not a JPEG, PNG, WebP, TIFF, GIF or AVIF image ({})",
            loader.chars().take(64).collect::<String>()
        )));
    }
    let width = number(field("width").await?)?.ok_or_else(unreadable)?;
    let height = number(field("height").await?)?.ok_or_else(unreadable)?;
    let orientation = number(field("orientation").await?)?
        .and_then(|o| u8::try_from(o).ok())
        .filter(|o| (1..=8).contains(o))
        .unwrap_or(1);
    Ok(ImageFacts {
        loader,
        width: width.max(1),
        height: height.max(1),
        orientation,
    })
}

/// One field of `vipsheader`: `None` when the file does not have it, which the
/// tool says by failing with exactly `vips_image_get: field "<name>" not found`
/// as its last line. Any other failure, and a value of more than one line or of
/// none, is a file the app cannot read.
async fn field(
    tools: &Tools,
    file: &Path,
    name: &str,
    cancel: &CancellationToken,
    limit: Option<Duration>,
) -> Result<Option<String>, JobError> {
    let unreadable = || JobError::Unsupported(UNREADABLE.to_owned());
    let args = [OsString::from("-f"), OsString::from(name), vips_arg(file)];
    let ran = run(&tools.vipsheader, &args, cancel, limit).await?;
    if !ran.ok {
        let absent = format!("vips_image_get: field \"{name}\" not found");
        return if last_line(&ran.stderr) == absent {
            Ok(None)
        } else {
            Err(unreadable())
        };
    }
    let value = ran.stdout.strip_suffix('\n').unwrap_or(&ran.stdout);
    let value = value.strip_suffix('\r').unwrap_or(value);
    if value.is_empty() || value.contains(['\n', '\r']) {
        return Err(unreadable());
    }
    Ok(Some(value.to_owned()))
}

/// progress is called with 0.0 to 1.0. `limits` bounds the picture's pixels
/// and each run of a tool; what is `None` is not bounded.
pub async fn make_image(
    tools: &Tools,
    source: &Path,
    settings: &ImageSettings,
    work: &Path,
    progress: &(dyn Fn(f32) + Sync),
    cancel: &CancellationToken,
    limits: &JobLimits,
) -> Result<Made, JobError> {
    let made = encode_within(
        tools,
        source,
        settings,
        work,
        progress,
        cancel,
        limits,
        Shrink::ToFit,
    );
    match made.await? {
        Encoded::Made(made) => Ok(made),
        // Never with `Shrink::ToFit`.
        Encoded::OverAtFloor(size) => Err(over_at_floor(settings.max_bytes, size)),
    }
}

fn over_at_floor(max: u64, size: u64) -> JobError {
    JobError::Encoder(format!(
        "cannot fit {max} bytes, {size} at the lowest quality"
    ))
}

/// Whether `encode_within` may make the picture smaller than its limits
/// give it, to fit its bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Shrink {
    /// Each try at most 0.95 of the last on each side, until it fits.
    ToFit,
    /// Never: over the bytes at the lowest quality, the size found is
    /// answered, and the caller makes a smaller source.
    Never,
}

pub(crate) enum Encoded {
    Made(Made),
    /// The bytes of the encode at the lowest quality, over the limit; no
    /// file is left.
    OverAtFloor(u64),
}

/// `make_image`, shrinking the picture only as `shrink` allows.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn encode_within(
    tools: &Tools,
    source: &Path,
    settings: &ImageSettings,
    work: &Path,
    progress: &(dyn Fn(f32) + Sync),
    cancel: &CancellationToken,
    limits: &JobLimits,
    shrink: Shrink,
) -> Result<Encoded, JobError> {
    let (ext, content_type) = match settings.format {
        ImageFormat::Jpeg => ("jpg", "image/jpeg"),
        ImageFormat::Webp => ("webp", "image/webp"),
        ImageFormat::Avif => ("avif", "image/avif"),
    };
    let out = work.join(format!("out.{ext}"));
    let next = work.join(format!("next.{ext}"));
    let mut leftovers = Leftovers(vec![out.clone(), next.clone()]);

    let input = if ends_in_bracket(source) {
        let linked = work.join("source");
        leftovers.0.push(linked.clone());
        let _ = std::fs::remove_file(&linked);
        if std::fs::hard_link(source, &linked).is_err() {
            std::fs::copy(source, &linked)
                .map_err(|e| JobError::Encoder(format!("cannot copy the original: {e}")))?;
        }
        linked
    } else {
        source.to_owned()
    };

    // A phone's HEIC (a HEIF of HEVC pictures, told by its brands) is
    // decoded by FFmpeg first, whole and upright: every image job, a
    // picture's or a recipe's, comes this way. libvips reads only its PNG.
    let input = if file_is_hevc_heif(&input) {
        // A small file may hold a grid of 65535 by 65535: with a limit set,
        // its sides are probed before FFmpeg decodes a pixel of it.
        if let Some(most) = limits.max_pixels {
            let (width, height) = heic_sides(tools, &input, cancel, limits.image_tool).await?;
            if u64::from(width) * u64::from(height) > most {
                return Err(too_large(width, height));
            }
        }
        leftovers.0.push(decoded_heic(work));
        decode_heic(tools, &input, work, cancel, limits).await?
    } else {
        input
    };

    let facts = read_facts(tools, &input, cancel, limits.image_tool).await?;
    // A small file may claim 65535 by 65535, and every encode decodes it
    // again: the device's limit, when one is set, refuses it here.
    let pixels = u64::from(facts.width) * u64::from(facts.height);
    if limits.max_pixels.is_some_and(|most| pixels > most) {
        return Err(too_large(facts.width, facts.height));
    }
    let source_sides = facts.displayed();
    // As displayed. To keep the metadata, `encode` is given the sides as
    // stored and the picture is not turned; to strip it, `vips thumbnail`
    // turns the picture upright before it sizes it, so it takes them as
    // displayed.
    let mut sides = fit(
        source_sides.0,
        source_sides.1,
        settings.max_width,
        settings.max_height,
    );
    let stored = |(w, h): (u32, u32)| {
        if facts.turned() && settings.metadata == Metadata::Keep {
            (h, w)
        } else {
            (w, h)
        }
    };

    let mut encoder = Encoder {
        tools,
        input: &input,
        next: &next,
        format: settings.format,
        metadata: settings.metadata,
        progress,
        cancel,
        limit: limits.image_tool,
        count: 0,
    };
    let max = settings.max_bytes;
    let keep = || {
        std::fs::rename(&next, &out)
            .map_err(|e| JobError::Encoder(format!("cannot keep the result: {e}")))
    };

    if encoder.encode(TOP_QUALITY, stored(sides)).await? <= max {
        keep()?;
    } else {
        let mut size = encoder.encode(FLOOR_QUALITY, stored(sides)).await?;
        if size <= max {
            keep()?;
            let (mut low, mut high) = (FLOOR_QUALITY + 1, TOP_QUALITY - 1);
            while low <= high {
                let quality = low + (high - low) / 2;
                if encoder.encode(quality, stored(sides)).await? <= max {
                    keep()?;
                    low = quality + 1;
                } else {
                    high = quality - 1;
                }
            }
        } else if shrink == Shrink::Never {
            return Ok(Encoded::OverAtFloor(size));
        } else {
            // Until it fits, or is 1 by 1: each try is at most 0.95 of the
            // last on each side, so the search ends.
            loop {
                if sides == (1, 1) {
                    return Err(JobError::Encoder(format!(
                        "cannot fit {max} bytes, even at 1 pixel a side"
                    )));
                }
                sides = smaller(source_sides, sides, shrink_factor(max, size));
                size = encoder.encode(FLOOR_QUALITY, stored(sides)).await?;
                if size <= max {
                    keep()?;
                    break;
                }
            }
        }
    }
    let _ = std::fs::remove_file(&next);

    // The source was read; a result that cannot be is the encoder's fault.
    let made = read_facts(tools, &out, cancel, limits.image_tool)
        .await
        .map_err(|e| match e {
            JobError::Unsupported(detail) => {
                JobError::Encoder(format!("cannot read the result: {detail}"))
            }
            other => other,
        })?;
    let size = std::fs::metadata(&out)
        .map_err(|e| JobError::Encoder(format!("cannot read the result: {e}")))?
        .len();
    let (width, height) = made.displayed();
    // It should never happen; checked, it is a promise of the code.
    if !within((width, height), size, settings, source_sides) {
        return Err(JobError::Encoder(
            "the result is outside its limits".to_owned(),
        ));
    }
    progress(1.0);
    leftovers.0.retain(|p| p != &out);
    Ok(Encoded::Made(Made {
        path: out,
        size,
        content_type,
        width,
        height,
        encoder: None,
    }))
}

/// How much smaller each side of the next try is, from the bytes of the
/// last and the limit: 0.5 to 0.95.
pub(crate) fn shrink_factor(max: u64, size: u64) -> f64 {
    ((max as f64 / size as f64).sqrt() * 0.95).clamp(0.5, 0.95)
}

fn too_large(width: u32, height: u32) -> JobError {
    JobError::Unsupported(format!("the picture is too large ({width} by {height})"))
}

/// The work files of one `make_image`, removed when it ends however it ends:
/// with an error, or dropped when its job is cancelled.
pub(crate) struct Leftovers(pub(crate) Vec<PathBuf>);

impl Drop for Leftovers {
    fn drop(&mut self) {
        for path in &self.0 {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// One encode is one run of `vips thumbnail`, always from the original.
struct Encoder<'a> {
    tools: &'a Tools,
    input: &'a Path,
    next: &'a Path,
    format: ImageFormat,
    metadata: Metadata,
    progress: &'a (dyn Fn(f32) + Sync),
    cancel: &'a CancellationToken,
    /// Of each run.
    limit: Option<Duration>,
    count: i32,
}

impl Encoder<'_> {
    /// Writes `next` at this quality and size, and answers its size in bytes.
    async fn encode(&mut self, quality: u8, (width, height): (u32, u32)) -> Result<u64, JobError> {
        // `keep=icc` keeps the colour profile and nothing else: no EXIF, XMP
        // or IPTC, and no gain map of an Ultra HDR JPEG.
        let keep = match self.metadata {
            Metadata::Keep => "all",
            Metadata::Strip => "icc",
        };
        let options = match self.format {
            ImageFormat::Jpeg => {
                format!("Q={quality},keep={keep},optimize_coding,background=255 255 255")
            }
            ImageFormat::Webp => format!("Q={quality},keep={keep}"),
            ImageFormat::Avif => format!("Q={quality},keep={keep},compression=av1"),
        };
        let mut out = vips_arg(self.next);
        out.push(format!("[{options}]"));
        let mut args = vec![
            OsString::from("thumbnail"),
            vips_arg(self.input),
            out,
            OsString::from(width.to_string()),
            OsString::from("--height"),
            OsString::from(height.to_string()),
            OsString::from("--size"),
            OsString::from("force"),
        ];
        // Kept, the orientation tag stays and the pixels are left as stored;
        // stripped, the tag goes, so the pixels are turned upright.
        if self.metadata == Metadata::Keep {
            args.push(OsString::from("--no-rotate"));
        }
        let ran = run(&self.tools.vips, &args, self.cancel, self.limit).await?;
        if !ran.ok {
            let line = last_line(&ran.stderr);
            return Err(JobError::Encoder(if line.is_empty() {
                "vips failed and said nothing".to_owned()
            } else {
                line
            }));
        }
        let size = std::fs::metadata(self.next)
            .map_err(|e| JobError::Encoder(format!("vips wrote no file: {e}")))?
            .len();
        self.count += 1;
        (self.progress)(1.0 - 0.5f32.powi(self.count));
        Ok(size)
    }
}

/// The next smaller size of the shrink, as displayed: each side of `current`
/// times `factor`, then the source's proportions inside that.
pub(crate) fn smaller(source: (u32, u32), current: (u32, u32), factor: f64) -> (u32, u32) {
    let side = |n: u32| ((f64::from(n) * factor).floor() as u32).max(1);
    fit(source.0, source.1, side(current.0), side(current.1))
}

/// Whether a result, as displayed, is inside the recipe's limits and no larger
/// than its source.
fn within(made: (u32, u32), bytes: u64, settings: &ImageSettings, source: (u32, u32)) -> bool {
    // `fit` takes a limit of 0 as 1.
    made.0 <= settings.max_width.max(1)
        && made.1 <= settings.max_height.max(1)
        && made.0 <= source.0
        && made.1 <= source.1
        && bytes <= settings.max_bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(max_width: u32, max_height: u32, max_bytes: u64) -> ImageSettings {
        ImageSettings {
            max_width,
            max_height,
            max_bytes,
            format: ImageFormat::Webp,
            metadata: crate::api::Metadata::Keep,
        }
    }

    #[test]
    fn the_shrink_keeps_the_proportions() {
        // Each side floored on its own would give 1 by 500.
        assert_eq!(smaller((3, 1000), (3, 1000), 0.5), (1, 333));
        assert_eq!(smaller((3000, 2000), (1200, 800), 0.5), (600, 400));
        assert_eq!(smaller((3000, 2000), (999, 666), 0.9), (898, 599));
        assert_eq!(smaller((1, 65535), (1, 65535), 0.5), (1, 32767));
        assert_eq!(smaller((5, 5), (1, 1), 0.5), (1, 1));
        for (w, h) in [(4000, 3000), (3000, 4000), (16_000, 2), (7, 9001)] {
            let (mut cw, mut ch) = (w, h);
            for _ in 0..12 {
                (cw, ch) = smaller((w, h), (cw, ch), 0.7);
                let drift = (f64::from(cw) * f64::from(h) / f64::from(w) - f64::from(ch)).abs();
                assert!(drift <= 1.0 || cw == 1 || ch == 1, "{w}x{h} -> {cw}x{ch}");
            }
        }
    }

    #[test]
    fn a_result_outside_its_limits_is_seen() {
        let limits = settings(800, 600, 100_000);
        assert!(within((800, 533), 100_000, &limits, (3000, 2000)));
        assert!(within((300, 200), 1, &limits, (300, 200)));
        assert!(!within((801, 533), 1_000, &limits, (3000, 2000)));
        assert!(!within((800, 601), 1_000, &limits, (3000, 2000)));
        assert!(!within((800, 533), 100_001, &limits, (3000, 2000)));
        assert!(!within((301, 200), 1_000, &limits, (300, 200)));
        assert!(!within((300, 201), 1_000, &limits, (300, 200)));
    }
}
