//! The image job: an original resized with libvips inside a recipe's two side
//! limits and under its byte limit.

use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use tokio_util::sync::CancellationToken;

use crate::api::{ImageFormat, ImageSettings};
use crate::error::JobError;
use crate::size::fit;
use crate::tools::{Tools, last_line, run};

const UNREADABLE: &str = "Not an image the app can read";
const ACCEPTED: [&str; 4] = ["jpegload", "pngload", "webpload", "tiffload"];
/// The first quality tried, and the floor of the search.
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

pub async fn read_facts(
    tools: &Tools,
    file: &Path,
    cancel: &CancellationToken,
) -> Result<ImageFacts, JobError> {
    let args = [OsString::from("-a"), vips_arg(file)];
    let ran = run(&tools.vipsheader, &args, cancel).await?;
    let unreadable = || JobError::Unsupported(UNREADABLE.to_owned());
    if !ran.ok {
        return Err(unreadable());
    }
    let mut fields = HashMap::new();
    for line in ran.stdout.lines() {
        if let Some((name, value)) = line.split_once(": ") {
            fields.entry(name).or_insert(value.trim());
        }
    }
    let number = |name: &str| fields.get(name).and_then(|v| v.parse::<u32>().ok());
    let (Some(width), Some(height), Some(loader)) =
        (number("width"), number("height"), fields.get("vips-loader"))
    else {
        return Err(unreadable());
    };
    let av1 = fields.get("heif-compression") == Some(&"av1");
    if !(ACCEPTED.contains(loader) || (*loader == "heifload" && av1)) {
        return Err(JobError::Unsupported(format!(
            "Not a JPEG, PNG, WebP, TIFF or AVIF image ({})",
            loader.chars().take(64).collect::<String>()
        )));
    }
    let orientation = number("orientation")
        .and_then(|o| u8::try_from(o).ok())
        .filter(|o| (1..=8).contains(o))
        .unwrap_or(1);
    Ok(ImageFacts {
        loader: (*loader).to_owned(),
        width: width.max(1),
        height: height.max(1),
        orientation,
    })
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
    let (width, height) = facts.displayed();
    let (width, height) = fit(width, height, settings.max_width, settings.max_height);
    let (mut width, mut height) = if facts.turned() {
        (height, width)
    } else {
        (width, height)
    };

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

    if encoder.encode(TOP_QUALITY, width, height).await? <= max {
        keep()?;
    } else {
        let mut size = encoder.encode(FLOOR_QUALITY, width, height).await?;
        if size <= max {
            keep()?;
            let (mut low, mut high) = (FLOOR_QUALITY + 1, TOP_QUALITY - 1);
            while low <= high {
                let quality = low + (high - low) / 2;
                if encoder.encode(quality, width, height).await? <= max {
                    keep()?;
                    low = quality + 1;
                } else {
                    high = quality - 1;
                }
            }
        } else {
            loop {
                if width == 1 && height == 1 {
                    return Err(JobError::Encoder(format!(
                        "Cannot fit {max} bytes, even at 1 pixel a side"
                    )));
                }
                let factor = ((max as f64 / size as f64).sqrt() * 0.95).clamp(0.5, 0.95);
                width = ((f64::from(width) * factor).floor() as u32).max(1);
                height = ((f64::from(height) * factor).floor() as u32).max(1);
                size = encoder.encode(FLOOR_QUALITY, width, height).await?;
                if size <= max {
                    keep()?;
                    break;
                }
            }
        }
    }
    let _ = std::fs::remove_file(&next);

    let made = read_facts(tools, &out, cancel).await?;
    let size = std::fs::metadata(&out)
        .map_err(|e| JobError::Encoder(format!("Cannot read the result: {e}")))?
        .len();
    let (width, height) = made.displayed();
    progress(1.0);
    leftovers.0.retain(|p| p != &out);
    Ok(Made {
        path: out,
        size,
        content_type,
        width,
        height,
    })
}

/// The work files of one `make_image`, removed when it ends however it ends:
/// with an error, or dropped when its job is cancelled.
struct Leftovers(Vec<PathBuf>);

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
    async fn encode(&mut self, quality: u8, width: u32, height: u32) -> Result<u64, JobError> {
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
        let ran = run(&self.tools.vips, &args, self.cancel).await?;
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
