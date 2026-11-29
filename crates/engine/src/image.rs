//! The image job: an original resized with libvips inside a recipe's two side
//! limits and under its byte limit.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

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

/// The facts come from `vipsheader -f <field>`, one field a run: a value is one
/// line, so no metadata of the file (which may hold newlines) can pass for a
/// field, as it could in the listing of `vipsheader -a`.
pub async fn read_facts(
    tools: &Tools,
    file: &Path,
    cancel: &CancellationToken,
) -> Result<ImageFacts, JobError> {
    let unreadable = || JobError::Unsupported(UNREADABLE.to_owned());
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
    let ran = run(&tools.vipsheader, &args, cancel).await?;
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
