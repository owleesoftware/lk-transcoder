//! The image job: an original resized with libvips inside a recipe's two side
//! limits and under its byte limit.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

use tokio_util::sync::CancellationToken;

use crate::api::{ImageFormat, ImageSettings};
use crate::error::JobError;
use crate::size::fit;
use crate::tools::{Tools, last_line, run};

const UNREADABLE: &str = "Not an image the app can read";
/// `uhdrload` reads a JPEG with an Ultra HDR gain map: it is a JPEG.
const ACCEPTED: [&str; 5] = ["jpegload", "uhdrload", "pngload", "webpload", "tiffload"];
/// The first quality tried, and the floor of the search.
const TOP_QUALITY: u8 = 90;
const FLOOR_QUALITY: u8 = 60;
/// How long one run of an image tool may take.
pub const IMAGE_TOOL_LIMIT: Duration = Duration::from_secs(10 * 60);
/// The most pixels (width times height) of a source the app decodes: a small
/// file may claim 65535 by 65535, and every encode decodes it again.
const MAX_PIXELS: u64 = 300_000_000;
/// The most smaller tries of the shrink.
const MAX_SHRINKS: u32 = 12;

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
pub async fn read_facts(
    tools: &Tools,
    file: &Path,
    cancel: &CancellationToken,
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

    let loader = field(tools, file, "vips-loader", cancel)
        .await?
        .ok_or_else(unreadable)?;
    let accepted = ACCEPTED.contains(&loader.as_str())
        || (loader == "heifload"
            && field(tools, file, "heif-compression", cancel)
                .await?
                .as_deref()
                == Some("av1"));
    if !accepted {
        return Err(JobError::Unsupported(format!(
            "Not a JPEG, PNG, WebP, TIFF or AVIF image ({})",
            loader.chars().take(64).collect::<String>()
        )));
    }
    let width = number(field(tools, file, "width", cancel).await?)?.ok_or_else(unreadable)?;
    let height = number(field(tools, file, "height", cancel).await?)?.ok_or_else(unreadable)?;
    let orientation = number(field(tools, file, "orientation", cancel).await?)?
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
) -> Result<Option<String>, JobError> {
    let unreadable = || JobError::Unsupported(UNREADABLE.to_owned());
    let args = [OsString::from("-f"), OsString::from(name), vips_arg(file)];
    let ran = run(&tools.vipsheader, &args, cancel, IMAGE_TOOL_LIMIT).await?;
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

/// progress is called with 0.0 to 1.0.
pub async fn make_image(
    tools: &Tools,
    source: &Path,
    settings: &ImageSettings,
    work: &Path,
    progress: &(dyn Fn(f32) + Sync),
    cancel: &CancellationToken,
) -> Result<Made, JobError> {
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
                .map_err(|e| JobError::Encoder(format!("Cannot copy the original: {e}")))?;
        }
        linked
    } else {
        source.to_owned()
    };

    let facts = read_facts(tools, &input, cancel).await?;
    if u64::from(facts.width) * u64::from(facts.height) > MAX_PIXELS {
        return Err(JobError::Unsupported(format!(
            "The picture is too large ({} by {})",
            facts.width, facts.height
        )));
    }
    let source_sides = facts.displayed();
    // As displayed; `encode` is given the sides as stored.
    let mut sides = fit(
        source_sides.0,
        source_sides.1,
        settings.max_width,
        settings.max_height,
    );
    let stored = |(w, h): (u32, u32)| if facts.turned() { (h, w) } else { (w, h) };

    let mut encoder = Encoder {
        tools,
        input: &input,
        next: &next,
        format: settings.format,
        progress,
        cancel,
        count: 0,
    };
    let max = settings.max_bytes;
    let keep = || {
        std::fs::rename(&next, &out)
            .map_err(|e| JobError::Encoder(format!("Cannot keep the result: {e}")))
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
        } else {
            let mut shrinks = 0;
            loop {
                if shrinks == MAX_SHRINKS {
                    return Err(JobError::Encoder(format!(
                        "Cannot fit {max} bytes after {MAX_SHRINKS} smaller tries"
                    )));
                }
                if sides == (1, 1) {
                    return Err(JobError::Encoder(format!(
                        "Cannot fit {max} bytes, even at 1 pixel a side"
                    )));
                }
                let factor = ((max as f64 / size as f64).sqrt() * 0.95).clamp(0.5, 0.95);
                sides = smaller(source_sides, sides, factor);
                shrinks += 1;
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
    let made = read_facts(tools, &out, cancel).await.map_err(|e| match e {
        JobError::Unsupported(detail) => {
            JobError::Encoder(format!("Cannot read the result: {detail}"))
        }
        other => other,
    })?;
    let size = std::fs::metadata(&out)
        .map_err(|e| JobError::Encoder(format!("Cannot read the result: {e}")))?
        .len();
    let (width, height) = made.displayed();
    // It should never happen; checked, it is a promise of the code.
    if !within((width, height), size, settings, source_sides) {
        return Err(JobError::Encoder(
            "The result is outside its limits".to_owned(),
        ));
    }
    progress(1.0);
    leftovers.0.retain(|p| p != &out);
    Ok(Made {
        path: out,
        size,
        content_type,
        width,
        height,
        encoder: None,
    })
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
    progress: &'a (dyn Fn(f32) + Sync),
    cancel: &'a CancellationToken,
    count: i32,
}

impl Encoder<'_> {
    /// Writes `next` at this quality and size, and answers its size in bytes.
    async fn encode(&mut self, quality: u8, (width, height): (u32, u32)) -> Result<u64, JobError> {
        let options = match self.format {
            ImageFormat::Jpeg => {
                format!("Q={quality},keep=all,optimize_coding,background=255 255 255")
            }
            ImageFormat::Webp => format!("Q={quality},keep=all"),
            ImageFormat::Avif => format!("Q={quality},keep=all,compression=av1"),
        };
        let mut out = vips_arg(self.next);
        out.push(format!("[{options}]"));
        let args = [
            OsString::from("thumbnail"),
            vips_arg(self.input),
            out,
            OsString::from(width.to_string()),
            OsString::from("--height"),
            OsString::from(height.to_string()),
            OsString::from("--size"),
            OsString::from("force"),
            OsString::from("--no-rotate"),
        ];
        let ran = run(&self.tools.vips, &args, self.cancel, IMAGE_TOOL_LIMIT).await?;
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
fn smaller(source: (u32, u32), current: (u32, u32), factor: f64) -> (u32, u32) {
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
        }
    }

    #[test]
    fn the_shrink_keeps_the_proportions() {
        // Each side floored on its own would give 1 by 500.
        assert_eq!(smaller((3, 1000), (3, 1000), 0.5), (1, 333));
        assert_eq!(smaller((3000, 2000), (1200, 800), 0.5), (600, 400));
        assert_eq!(smaller((3000, 2000), (999, 666), 0.9), (898, 599));
        // A side at 1 stays at 1, and the other still shrinks.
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
        // Wider, taller or larger than the recipe allows.
        assert!(!within((801, 533), 1_000, &limits, (3000, 2000)));
        assert!(!within((800, 601), 1_000, &limits, (3000, 2000)));
        assert!(!within((800, 533), 100_001, &limits, (3000, 2000)));
        // Larger than its source, on either side.
        assert!(!within((301, 200), 1_000, &limits, (300, 200)));
        assert!(!within((300, 201), 1_000, &limits, (300, 200)));
    }
}
