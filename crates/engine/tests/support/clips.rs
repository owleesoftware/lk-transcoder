//! Clips for the video tests, made with `ffmpeg` from its own test sources
//! (`testsrc2` and `sine`) in a temporary directory, 2 seconds of 640 by 360
//! unless a helper says otherwise. Each is checked with `ffprobe` before it
//! is handed out, so a clip that is not what its name says fails here and not
//! in the test. The tools are those of `LK_TRANSCODER_TOOLS` when it is set
//! (the pinned Windows builds the workflows fetch), else those on the path.
//!
//! The encoders are `libx264`, `libx265`, FFmpeg's own `aac`, `opus` and
//! `mjpeg`; the filters `testsrc2`, `color`, `sine`, `setparams`, `setfield`,
//! `format`, `lutyuv`, `geq`, `concat`, `signalstats` and `metadata`; the muxers
//! `mp4`, `mov`, `matroska` and `image2`. Every one is in the Homebrew build
//! and in the pinned Windows "essentials" build. The engine's tone map of an
//! HDR clip also needs `zscale` (libzimg) and `tonemap`, which the pinned
//! build has and Homebrew's own `ffmpeg` lacks (`zscale`): `Clips::new`
//! requires both, so the video tests fail, never skip, without them.
//! `Clips::plain` does not, for the tests of a video's pictures whose code
//! never tone-maps, so they run with Homebrew's own. No filter or option is
//! given a file's path.

#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};

use engine::tools::Tools;
use engine::video::Hdr;
use serde_json::Value;
use tempfile::TempDir;

const MISSING: &str = "install FFmpeg built with x264, x265 and libzimg on the path: brew install homebrew-ffmpeg/ffmpeg/ffmpeg --with-zimg";

pub const CREATED: &str = "2024-05-06T07:08:09Z";
pub const MAKE: &str = "Lightkeeper Test Camera";
pub const PLACE: &str = "+51.5074-000.1278/";

/// The tools the tests run: `in_dir($LK_TRANSCODER_TOOLS)`, else the path's.
pub fn tools() -> Tools {
    Tools::from_env()
}

fn picture(size: &str) -> Vec<String> {
    lavfi(&format!("testsrc2=size={size}:rate=30:duration=2"))
}

fn tone(frequency: u32) -> Vec<String> {
    lavfi(&format!(
        "sine=frequency={frequency}:sample_rate=48000:duration=2"
    ))
}

fn lavfi(source: &str) -> Vec<String> {
    ["-f", "lavfi", "-i", source].map(str::to_owned).to_vec()
}

fn words(list: &[&str]) -> Vec<String> {
    list.iter().map(|w| (*w).to_owned()).collect()
}

const X264: [&str; 6] = [
    "-c:v",
    "libx264",
    "-preset",
    "ultrafast",
    "-pix_fmt",
    "yuv420p",
];

/// HEVC, fast and quiet, tagged `hvc1` as Apple's players want it.
const X265: [&str; 8] = [
    "-c:v",
    "libx265",
    "-preset",
    "ultrafast",
    "-x265-params",
    "log-level=error",
    "-tag:v",
    "hvc1",
];

const PQ_PARAMS: &str = "log-level=error:hdr10=1:repeat-headers=1:\
    master-display=G(13250,34500)B(7500,3000)R(34000,16000)WP(15635,16450)L(10000000,1):\
    max-cll=1000,400";

/// `X265` with these `-x265-params`.
fn x265(params: &str) -> Vec<String> {
    let mut args = words(&X265);
    let at = args
        .iter()
        .position(|a| a == "-x265-params")
        .expect("the parameters")
        + 1;
    args[at] = params.to_owned();
    args
}

pub struct Clips {
    dir: TempDir,
    next: AtomicU32,
}

impl Clips {
    /// Clips for any video test: FFmpeg with x264, x265, `zscale` and
    /// `tonemap`, else the test fails.
    pub fn new() -> Clips {
        let clips = Clips::plain();
        let tools = tools();
        let filters = Command::new(&tools.ffmpeg)
            .args(["-hide_banner", "-v", "error", "-filters"])
            .output()
            .expect(MISSING);
        let filters = String::from_utf8_lossy(&filters.stdout);
        for filter in ["zscale", "tonemap"] {
            let listed = filters
                .lines()
                .any(|line| line.split_whitespace().nth(1) == Some(filter));
            assert!(listed, "{MISSING}");
        }
        clips
    }

    /// Clips for a test whose code under test never tone-maps: FFmpeg with
    /// x264 and x265 is enough, so Homebrew's own runs it.
    pub fn plain() -> Clips {
        let tools = tools();
        for tool in [&tools.ffmpeg, &tools.ffprobe] {
            let found = Command::new(tool)
                .args(["-v", "error", "-version"])
                .output()
                .is_ok_and(|o| o.status.success());
            assert!(found, "{MISSING}");
        }
        let encoders = Command::new(&tools.ffmpeg)
            .args(["-v", "error", "-encoders"])
            .output()
            .expect(MISSING);
        let encoders = String::from_utf8_lossy(&encoders.stdout);
        for encoder in [" libx264 ", " libx265 "] {
            assert!(encoders.contains(encoder), "{MISSING}");
        }
        Clips {
            dir: tempfile::tempdir().expect("a temporary directory"),
            next: AtomicU32::new(0),
        }
    }

    pub fn dir(&self) -> &Path {
        self.dir.path()
    }

    fn name(&self, ext: &str) -> PathBuf {
        let n = self.next.fetch_add(1, Ordering::Relaxed);
        self.dir.path().join(format!("c{n}.{ext}"))
    }

    fn make(&self, ext: &str, args: Vec<String>) -> PathBuf {
        let out = self.name(ext);
        ffmpeg(&args, &out);
        out
    }

    /// H.264 in `yuv420p` with AAC, created at `CREATED`.
    pub fn base(&self) -> PathBuf {
        let mut args = picture("640x360");
        args.extend(tone(440));
        args.extend(words(&X264));
        args.extend(words(&["-c:a", "aac", "-metadata"]));
        args.push(format!("creation_time={CREATED}"));
        let out = self.make("mp4", args);
        let probed = probe(&out);
        check(&probed, &out, "video", "codec_name", "h264");
        check(&probed, &out, "video", "pix_fmt", "yuv420p");
        check(&probed, &out, "audio", "codec_name", "aac");
        let created = probed["format"]["tags"]["creation_time"]
            .as_str()
            .unwrap_or("");
        assert!(
            created.starts_with("2024-05-06T07:08:09"),
            "{out:?}: {created}"
        );
        out
    }

    /// 640 by 360, 25 frames a second, `seconds` long, every pixel grey
    /// 25 × t (t in seconds, the frame's time), H.264, no audio. The grey is
    /// drawn in RGB, so a frame read back as RGB is that grey, give or take
    /// the rounding of the trip through 8-bit `yuv420p`.
    pub fn ramp_clip(&self, seconds: u32) -> PathBuf {
        let mut args = lavfi(&format!(
            "color=c=black:size=640x360:rate=25:duration={seconds},format=rgb24,geq=r=25*T:g=25*T:b=25*T"
        ));
        args.extend(words(&X264));
        let out = self.make("mp4", args);
        let probed = probe(&out);
        check(&probed, &out, "video", "codec_name", "h264");
        assert!(streams(&probed, "audio").is_empty(), "{out:?}");
        let length = duration(&probed);
        assert!(
            (length - f64::from(seconds)).abs() < 0.05,
            "{out:?}: {length}"
        );
        out
    }

    /// One frame of grey, 640 by 360 at 25 frames a second (0.04 s), H.264.
    pub fn one_frame(&self) -> PathBuf {
        let mut args = lavfi("color=c=gray:size=640x360:rate=25:duration=0.04");
        args.extend(words(&X264));
        let out = self.make("mp4", args);
        let frames = streams(&probe(&out), "video")[0]["nb_frames"].clone();
        assert_eq!(frames, "1", "{out:?}");
        out
    }

    /// A long clip and a large file, standing in for a phone's video on R2:
    /// 160 by 90 of `testsrc2`, 25 frames a second, a key frame every
    /// second, H.264 at a constant 1.6 Mb/s (x264's `nal-hrd=cbr` pads each
    /// frame with filler, so the bytes cost no encoding), no audio. Twenty
    /// minutes are about 240 MB, made in about 5 seconds.
    pub fn long(&self, seconds: u32) -> PathBuf {
        let mut args = lavfi(&format!("testsrc2=size=160x90:rate=25:duration={seconds}"));
        args.extend(words(&X264));
        args.extend(words(&[
            "-g",
            "25",
            "-b:v",
            "1600k",
            "-minrate",
            "1600k",
            "-maxrate",
            "1600k",
            "-bufsize",
            "800k",
            "-x264-params",
            "nal-hrd=cbr:force-cfr=1",
        ]));
        let out = self.make("mp4", args);
        let length = duration(&probe(&out));
        assert!(
            (length - f64::from(seconds)).abs() < 1.0,
            "{out:?}: {length}"
        );
        out
    }

    /// HEVC in `yuv420p` with AAC.
    pub fn hevc(&self) -> PathBuf {
        let mut args = picture("640x360");
        args.extend(tone(440));
        args.extend(words(&X265));
        args.extend(words(&["-pix_fmt", "yuv420p", "-c:a", "aac"]));
        let out = self.make("mp4", args);
        let probed = probe(&out);
        check(&probed, &out, "video", "codec_name", "hevc");
        check(&probed, &out, "video", "pix_fmt", "yuv420p");
        check(&probed, &out, "audio", "codec_name", "aac");
        out
    }

    /// HEVC in 10 bits, BT.2020, with this transfer; no audio. The tags are
    /// set on the frames (`setparams`), which x265 writes into the stream.
    /// `x265_params` replaces the quiet `log-level=error`.
    fn hdr(&self, transfer: &str, x265_params: &str) -> PathBuf {
        let mut args = picture("640x360");
        args.push("-vf".to_owned());
        args.push(format!(
            "setparams=color_primaries=bt2020:color_trc={transfer}:colorspace=bt2020nc,format=yuv420p10le"
        ));
        args.extend(x265(x265_params));
        let out = self.make("mp4", args);
        let probed = probe(&out);
        check(&probed, &out, "video", "codec_name", "hevc");
        check(&probed, &out, "video", "pix_fmt", "yuv420p10le");
        check(&probed, &out, "video", "color_primaries", "bt2020");
        check(&probed, &out, "video", "color_transfer", transfer);
        out
    }

    /// PQ, mastered as HDR10 is: its frames carry `Mastering display
    /// metadata` (a P3 display of 1000 nits) and `Content light level
    /// metadata` (1000 and 400).
    pub fn pq(&self) -> PathBuf {
        let out = self.hdr("smpte2084", PQ_PARAMS);
        let types = first_frame_side_data(&out);
        for kind in ["Mastering display metadata", "Content light level metadata"] {
            assert!(types.iter().any(|t| t == kind), "{out:?}: {types:?}");
        }
        out
    }

    pub fn hlg(&self) -> PathBuf {
        self.hdr("arib-std-b67", "log-level=error")
    }

    /// `hlg()` turned `degrees` clockwise by its display matrix, the stream
    /// copied.
    pub fn rotated_hlg(&self, degrees: u16) -> PathBuf {
        let hlg = self.hlg();
        let out = self.name("mp4");
        let anticlockwise = format!("-{degrees}");
        let args = words(&[
            "-display_rotation",
            &anticlockwise,
            "-i",
            s(&hlg),
            "-c",
            "copy",
        ]);
        ffmpeg(&args, &out);
        let probed = probe(&out);
        check(&probed, &out, "video", "color_transfer", "arib-std-b67");
        let rotation = streams(&probed, "video")[0]["side_data_list"]
            .as_array()
            .and_then(|list| list.iter().find_map(|d| d["rotation"].as_f64()))
            .unwrap_or(0.0);
        assert_eq!(
            (-rotation).rem_euclid(360.0),
            f64::from(degrees % 360),
            "{out:?}"
        );
        out
    }

    /// A flat grey at HDR's reference white, 203 nits, in 10-bit HEVC: Y 573
    /// in PQ, 721 (75 percent) in HLG.
    pub fn reference_white(&self, hdr: Hdr) -> PathBuf {
        let luma = match hdr {
            Hdr::Pq => 573,
            Hdr::Hlg => 721,
        };
        let transfer = hdr.transfer();
        let mut args = lavfi("color=c=gray:size=640x360:rate=30:duration=2");
        args.push("-vf".to_owned());
        args.push(format!(
            "format=yuv420p10le,lutyuv=y={luma}:u=512:v=512,setparams=range=tv:color_primaries=bt2020:color_trc={transfer}:colorspace=bt2020nc"
        ));
        args.extend(x265("log-level=error"));
        let out = self.make("mp4", args);
        let probed = probe(&out);
        check(&probed, &out, "video", "pix_fmt", "yuv420p10le");
        check(&probed, &out, "video", "color_transfer", transfer);
        out
    }

    /// `pq()` made 8 bits and tagged BT.709 with no tone map, which keeps
    /// its mastering display as stream side data: a result the check refuses.
    /// The frames are relabelled (`setparams`): FFmpeg 9.1 keeps a frame's
    /// own transfer and primaries over `-color_trc` and `-color_primaries`.
    pub fn keeps_mastering(&self) -> PathBuf {
        let pq = self.pq();
        let out = self.name("mp4");
        let mut args = words(&[
            "-i",
            s(&pq),
            "-vf",
            "setparams=color_trc=bt709:color_primaries=bt709:colorspace=bt709",
        ]);
        args.extend(words(&X264));
        args.extend(words(&[
            "-color_trc",
            "bt709",
            "-color_primaries",
            "bt709",
            "-colorspace",
            "bt709",
        ]));
        ffmpeg(&args, &out);
        let probed = probe(&out);
        check(&probed, &out, "video", "pix_fmt", "yuv420p");
        check(&probed, &out, "video", "color_transfer", "bt709");
        let kept = streams(&probed, "video")[0]["side_data_list"]
            .as_array()
            .is_some_and(|list| {
                list.iter()
                    .any(|d| d["side_data_type"] == "Mastering display metadata")
            });
        assert!(kept, "{out:?}: {probed}");
        out
    }

    /// HEVC in 10 bits with no colour tag at all.
    pub fn ten_bit(&self) -> PathBuf {
        let mut args = picture("640x360");
        args.extend(words(&["-vf", "format=yuv420p10le"]));
        args.extend(words(&X265));
        let out = self.make("mp4", args);
        let probed = probe(&out);
        check(&probed, &out, "video", "codec_name", "hevc");
        check(&probed, &out, "video", "pix_fmt", "yuv420p10le");
        check(&probed, &out, "video", "color_transfer", "");
        out
    }

    /// The base's streams in a Matroska file.
    pub fn mkv(&self) -> PathBuf {
        let mut args = picture("640x360");
        args.extend(tone(440));
        args.extend(words(&X264));
        args.extend(words(&["-c:a", "aac"]));
        let out = self.make("mkv", args);
        let probed = probe(&out);
        assert_eq!(probed["format"]["format_name"], "matroska,webm", "{out:?}");
        check(&probed, &out, "video", "codec_name", "h264");
        out
    }

    /// H.264 in Matroska written as a live stream, as a browser's recorder
    /// writes a WebM: the container has no duration. (A real WebM needs VP8
    /// or VP9, whose encoder is not in every build; ffprobe names both
    /// `matroska,webm`.)
    pub fn live_matroska(&self) -> PathBuf {
        let mut args = picture("640x360");
        args.extend(words(&X264));
        args.extend(words(&["-f", "matroska", "-live", "1"]));
        let out = self.make("mkv", args);
        let probed = probe(&out);
        assert_eq!(probed["format"]["format_name"], "matroska,webm", "{out:?}");
        assert!(probed["format"].get("duration").is_none(), "{out:?}");
        check(&probed, &out, "video", "codec_name", "h264");
        out
    }

    /// H.264 with Opus audio, in an MP4 (FFmpeg's own Opus encoder).
    pub fn opus_audio(&self) -> PathBuf {
        let mut args = picture("640x360");
        args.extend(tone(440));
        args.extend(words(&X264));
        args.extend(words(&["-c:a", "opus", "-strict", "experimental"]));
        let out = self.make("mp4", args);
        check(&probe(&out), &out, "audio", "codec_name", "opus");
        out
    }

    /// H.264 with two AAC streams.
    pub fn two_audio(&self) -> PathBuf {
        let mut args = picture("640x360");
        args.extend(tone(440));
        args.extend(tone(880));
        args.extend(words(&["-map", "0", "-map", "1", "-map", "2"]));
        args.extend(words(&X264));
        args.extend(words(&["-c:a", "aac"]));
        let out = self.make("mp4", args);
        let audio = streams(&probe(&out), "audio");
        assert_eq!(audio.len(), 2, "{out:?}");
        assert!(audio.iter().all(|a| a["codec_name"] == "aac"), "{out:?}");
        out
    }

    /// H.264 and no audio.
    pub fn silent(&self) -> PathBuf {
        self.sized(640, 360)
    }

    /// H.264 of this size, no audio. Each side must be even.
    pub fn sized(&self, width: u32, height: u32) -> PathBuf {
        let mut args = picture(&format!("{width}x{height}"));
        args.extend(words(&X264));
        let out = self.make("mp4", args);
        let probed = probe(&out);
        let video = &streams(&probed, "video")[0];
        assert_eq!(
            (video["width"].as_u64(), video["height"].as_u64()),
            (Some(width.into()), Some(height.into())),
            "{out:?}"
        );
        assert!(streams(&probed, "audio").is_empty(), "{out:?}");
        out
    }

    /// The base with a display rotation of `degrees` clockwise, the streams
    /// copied. ffmpeg's `-display_rotation` is anticlockwise, as ffprobe's
    /// `rotation` is.
    pub fn rotated(&self, degrees: u16) -> PathBuf {
        let base = self.base();
        let out = self.name("mp4");
        let anticlockwise = format!("-{degrees}");
        let args = words(&[
            "-display_rotation",
            &anticlockwise,
            "-i",
            s(&base),
            "-c",
            "copy",
        ]);
        ffmpeg(&args, &out);
        let probed = probe(&out);
        let rotation = streams(&probed, "video")[0]["side_data_list"]
            .as_array()
            .and_then(|list| list.iter().find_map(|d| d["rotation"].as_f64()))
            .unwrap_or(0.0);
        assert_eq!(
            (-rotation).rem_euclid(360.0),
            f64::from(degrees % 360),
            "{out:?}"
        );
        out
    }

    /// The base with a display matrix that turns the picture `degrees`
    /// clockwise and mirrors it left to right, the streams copied.
    pub fn mirrored(&self, degrees: u16) -> PathBuf {
        let base = self.base();
        let out = self.name("mp4");
        let anticlockwise = format!("-{degrees}");
        let args = words(&[
            "-display_rotation",
            &anticlockwise,
            "-display_hflip",
            "-i",
            s(&base),
            "-c",
            "copy",
        ]);
        ffmpeg(&args, &out);
        let matrix = display_matrix(&probe(&out)).expect("a display matrix");
        assert!(is_mirror(&matrix), "{out:?}: {matrix}");
        out
    }

    /// The first `seconds` of `file`, the streams copied.
    pub fn first_seconds(&self, file: &Path, seconds: u32) -> PathBuf {
        let out = self.name("mp4");
        let length = seconds.to_string();
        ffmpeg(&words(&["-i", s(file), "-t", &length, "-c", "copy"]), &out);
        let duration = duration(&probe(&out));
        assert!(
            (duration - f64::from(seconds)).abs() < 0.1,
            "{out:?}: {duration}"
        );
        out
    }

    /// An MP4 of AAC alone.
    pub fn audio_only(&self) -> PathBuf {
        let mut args = tone(440);
        args.extend(words(&["-c:a", "aac"]));
        let out = self.make("mp4", args);
        let probed = probe(&out);
        assert!(streams(&probed, "video").is_empty(), "{out:?}");
        check(&probed, &out, "audio", "codec_name", "aac");
        out
    }

    /// The base with its index first, cut off after 60 % of its bytes:
    /// ffprobe still reads the whole two seconds from the index.
    pub fn cut_off(&self) -> PathBuf {
        let base = self.base();
        let whole = self.name("mp4");
        ffmpeg(
            &words(&["-i", s(&base), "-c", "copy", "-movflags", "+faststart"]),
            &whole,
        );
        let bytes = std::fs::read(&whole).expect("the clip");
        let out = self.name("mp4");
        std::fs::write(&out, &bytes[..bytes.len() * 6 / 10]).expect("written");
        let duration = duration(&probe(&out));
        assert!((duration - 2.0).abs() < 0.1, "{out:?}: {duration}");
        out
    }

    /// H.264 whose pixels are a third wider than tall (a sample aspect ratio
    /// of 4:3), no audio.
    pub fn non_square(&self) -> PathBuf {
        let mut args = picture("640x360");
        args.extend(words(&["-vf", "setsar=4/3"]));
        args.extend(words(&X264));
        let out = self.make("mp4", args);
        check(&probe(&out), &out, "video", "sample_aspect_ratio", "4:3");
        out
    }

    /// H.264 coded as interlaced fields, the top field first, no audio: the
    /// frames are marked top field first (`setfield`) and x264 codes them as
    /// fields (`-flags +ilme+ildct`). ffprobe reads `field_order` `tt`.
    /// (FFmpeg 9.1 takes no `-top` as an output option.)
    pub fn interlaced(&self) -> PathBuf {
        let mut args = picture("640x360");
        args.extend(words(&["-vf", "setfield=tff", "-flags", "+ilme+ildct"]));
        args.extend(words(&X264));
        let out = self.make("mp4", args);
        check(&probe(&out), &out, "video", "field_order", "tt");
        out
    }

    /// The base with a cover picture that ffprobe lists first, as stream 0,
    /// ahead of the H.264 and the AAC. FFmpeg writes the cover in the `udta`
    /// box after the tracks, where it is listed last, so the boxes of `moov`
    /// are put in the order `mvhd`, `udta`, the rest. `moov` keeps its size,
    /// so no offset into `mdat` moves.
    pub fn cover_first(&self) -> PathBuf {
        let cover = self.jpeg();
        let base = self.base();
        let covered = self.name("mp4");
        ffmpeg(
            &words(&[
                "-i",
                s(&cover),
                "-i",
                s(&base),
                "-map",
                "0",
                "-map",
                "1:v",
                "-map",
                "1:a",
                "-c",
                "copy",
                "-disposition:v:0",
                "attached_pic",
            ]),
            &covered,
        );
        let mut bytes = std::fs::read(&covered).expect("the clip");
        let (moov, moov_size) = boxes(&bytes, 0, bytes.len())
            .into_iter()
            .find(|b| &b.0 == b"moov")
            .map(|b| (b.1, b.2))
            .expect("a moov box");
        let children = boxes(&bytes, moov + 8, moov + moov_size);
        let rank = |kind: &[u8; 4]| match kind {
            b"mvhd" => 0,
            b"udta" => 1,
            _ => 2,
        };
        let mut ordered = children.clone();
        ordered.sort_by_key(|b| rank(&b.0));
        let body: Vec<u8> = ordered
            .iter()
            .flat_map(|b| bytes[b.1..b.1 + b.2].to_vec())
            .collect();
        bytes.splice(moov + 8..moov + moov_size, body);
        let out = self.name("mp4");
        std::fs::write(&out, &bytes).expect("written");
        let probed = probe(&out);
        let first = &probed["streams"][0];
        assert_eq!(first["disposition"]["attached_pic"], 1, "{out:?}");
        assert_eq!(probed["streams"][1]["codec_name"], "h264", "{out:?}");
        out
    }

    /// The last 2.5 seconds of a 4-second H.264 with AAC, cut with a stream
    /// copy from 1.5 seconds in: the copy starts at the key frame before, at
    /// 1 second, and an edit list hides the first half second, so 15 of its
    /// packets are never displayed.
    pub fn trimmed(&self) -> PathBuf {
        let mut args = lavfi("testsrc2=size=640x360:rate=30:duration=4");
        args.extend(lavfi("sine=frequency=440:sample_rate=48000:duration=4"));
        args.extend(words(&X264));
        args.extend(words(&["-g", "30", "-c:a", "aac"]));
        let long = self.make("mp4", args);
        let out = self.name("mp4");
        ffmpeg(&words(&["-ss", "1.5", "-i", s(&long), "-c", "copy"]), &out);
        let count = |entry: &str| {
            run_ffprobe(&[
                "-v",
                "error",
                "-select_streams",
                "v:0",
                "-show_entries",
                entry,
                "-of",
                "csv=p=0",
                s(&out),
            ])
            .lines()
            .count()
        };
        assert_eq!(count("packet=pts_time"), 90, "{out:?}");
        assert_eq!(count("frame=best_effort_timestamp_time"), 75, "{out:?}");
        out
    }

    /// H.264 whose first second is at 30 frames a second and the next at 15:
    /// 45 frames, each kept at its own time.
    pub fn uneven_frames(&self) -> PathBuf {
        let mut args = lavfi("testsrc2=size=640x360:rate=30:duration=1");
        args.extend(lavfi("testsrc2=size=640x360:rate=15:duration=1"));
        args.extend(words(&[
            "-filter_complex",
            "[0:v][1:v]concat=n=2:v=1:a=0[v]",
            "-map",
            "[v]",
            "-fps_mode",
            "passthrough",
        ]));
        args.extend(words(&X264));
        let out = self.make("mp4", args);
        let counted = run_ffprobe(&[
            "-v",
            "error",
            "-count_packets",
            "-select_streams",
            "v:0",
            "-show_entries",
            "stream=nb_read_packets",
            "-of",
            "csv=p=0",
            s(&out),
        ]);
        assert_eq!(counted.trim(), "45", "{out:?}");
        let mut times: Vec<f64> = run_ffprobe(&[
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_entries",
            "packet=pts_time",
            "-of",
            "csv=p=0",
            s(&out),
        ])
        .lines()
        .map(|line| line.trim().parse().expect("a time"))
        .collect();
        times.sort_by(f64::total_cmp);
        let gaps = |from: f64, to: f64| -> Vec<f64> {
            times
                .windows(2)
                .filter(|w| w[0] >= from && w[1] < to)
                .map(|w| w[1] - w[0])
                .collect()
        };
        let near = |gaps: &[f64], gap: f64| gaps.iter().all(|g| (g - gap).abs() < 0.005);
        let (first, second) = (gaps(0.0, 1.0), gaps(1.0, 2.0));
        assert!(
            first.len() == 29 && near(&first, 1.0 / 30.0),
            "{out:?}: {first:?}"
        );
        assert!(
            second.len() == 14 && near(&second, 1.0 / 15.0),
            "{out:?}: {second:?}"
        );
        out
    }

    /// A MOV of H.264 with a timecode track and the tag
    /// `com.apple.quicktime.make`, no audio.
    pub fn with_timecode(&self) -> PathBuf {
        let mut args = picture("640x360");
        args.extend(words(&X264));
        args.extend(words(&["-timecode", "01:00:00:00", "-metadata"]));
        args.push(format!("com.apple.quicktime.make={MAKE}"));
        args.extend(words(&["-movflags", "use_metadata_tags"]));
        let out = self.make("mov", args);
        let probed = probe(&out);
        assert_eq!(
            probed["format"]["tags"]["com.apple.quicktime.make"], MAKE,
            "{out:?}"
        );
        let data = streams(&probed, "data");
        assert!(
            data.iter().any(|d| d["codec_tag_string"] == "tmcd"),
            "{out:?}"
        );
        out
    }

    /// What a phone writes into a MOV, as `-metadata` options.
    fn phone_tags() -> Vec<String> {
        let mut args = words(&["-metadata"]);
        args.push(format!("creation_time={CREATED}"));
        args.push("-metadata".to_owned());
        args.push(format!("com.apple.quicktime.make={MAKE}"));
        args.extend(words(&[
            "-metadata",
            &format!("com.apple.quicktime.location.ISO6709={PLACE}"),
            "-metadata:s:v:0",
            "language=eng",
            "-metadata:s:v:0",
            "handler_name=CamVideo",
            "-movflags",
            "use_metadata_tags",
        ]));
        args
    }

    /// A MOV of H.264 and AAC as a phone writes it (`phone_tags`), turned
    /// `degrees` clockwise by its display matrix.
    // Named for where such a file comes from, not a conversion.
    #[allow(clippy::wrong_self_convention)]
    pub fn from_a_phone(&self, degrees: u16) -> PathBuf {
        let mut args = picture("640x360");
        args.extend(tone(440));
        args.extend(words(&X264));
        args.extend(words(&["-c:a", "aac"]));
        args.extend(Self::phone_tags());
        let plain = self.make("mov", args);
        let out = self.name("mov");
        let anticlockwise = format!("-{degrees}");
        let mut args = words(&[
            "-display_rotation",
            &anticlockwise,
            "-i",
            s(&plain),
            "-c",
            "copy",
        ]);
        args.extend(Self::phone_tags());
        ffmpeg(&args, &out);
        let probed = probe(&out);
        let tags = &probed["format"]["tags"];
        assert!(
            tags["creation_time"]
                .as_str()
                .is_some_and(|t| t.starts_with("2024-05-06T07:08:09")),
            "{out:?}: {tags}"
        );
        assert_eq!(tags["com.apple.quicktime.make"], MAKE, "{out:?}");
        assert_eq!(
            tags["com.apple.quicktime.location.ISO6709"], PLACE,
            "{out:?}"
        );
        let video = &streams(&probed, "video")[0];
        assert_eq!(video["tags"]["language"], "eng", "{out:?}");
        assert_eq!(video["tags"]["handler_name"], "CamVideo", "{out:?}");
        let rotation = video["side_data_list"]
            .as_array()
            .and_then(|list| list.iter().find_map(|d| d["rotation"].as_f64()))
            .unwrap_or(0.0);
        assert_eq!(
            (-rotation).rem_euclid(360.0),
            f64::from(degrees % 360),
            "{out:?}"
        );
        out
    }

    /// H.264 in `yuvj420p`, the full range, no audio.
    pub fn full_range(&self) -> PathBuf {
        let mut args = picture("640x360");
        args.extend(words(&[
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-pix_fmt",
            "yuvj420p",
            "-color_range",
            "pc",
        ]));
        let out = self.make("mp4", args);
        let probed = probe(&out);
        check(&probed, &out, "video", "pix_fmt", "yuvj420p");
        check(&probed, &out, "video", "color_range", "pc");
        out
    }

    /// One frame as a JPEG.
    pub fn jpeg(&self) -> PathBuf {
        let mut args = lavfi("testsrc2=size=64x36");
        args.extend(words(&["-frames:v", "1", "-c:v", "mjpeg", "-f", "image2"]));
        self.make("jpg", args)
    }

    pub fn file(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.dir.path().join(name);
        std::fs::write(&path, bytes).expect("written");
        path
    }
}

fn s(path: &Path) -> &str {
    path.to_str().expect("a temporary path in UTF-8")
}

/// `ffmpeg` writing `out`, quietly, never asking.
fn ffmpeg(args: &[String], out: &Path) {
    let ran = Command::new(tools().ffmpeg)
        .args(["-nostdin", "-v", "error", "-y"])
        .args(args)
        .arg(out)
        .output()
        .expect(MISSING);
    assert!(
        ran.status.success(),
        "ffmpeg {args:?}: {}",
        String::from_utf8_lossy(&ran.stderr)
    );
}

/// The boxes of an MP4 between `start` and `end`: each one's type, offset
/// and size (32-bit sizes only, as FFmpeg writes a small file).
fn boxes(bytes: &[u8], start: usize, end: usize) -> Vec<([u8; 4], usize, usize)> {
    let mut found = Vec::new();
    let mut at = start;
    while at + 8 <= end {
        let size = u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap()) as usize;
        assert!(
            size >= 8 && at + size <= end,
            "a box of size {size} at {at}"
        );
        found.push((bytes[at + 4..at + 8].try_into().unwrap(), at, size));
        at += size;
    }
    found
}

/// The container's duration in seconds.
pub fn duration(probed: &Value) -> f64 {
    probed["format"]["duration"]
        .as_str()
        .and_then(|d| d.parse().ok())
        .expect("a duration")
}

/// The display matrix of the first video stream as ffprobe prints it.
pub fn display_matrix(probed: &Value) -> Option<String> {
    streams(probed, "video")
        .first()?
        .get("side_data_list")?
        .as_array()?
        .iter()
        .find(|d| d["side_data_type"] == "Display Matrix")?["displaymatrix"]
        .as_str()
        .map(str::to_owned)
}

/// Whether a display matrix as ffprobe prints it mirrors the picture: the
/// determinant of its turning part is negative.
pub fn is_mirror(matrix: &str) -> bool {
    let numbers: Vec<f64> = matrix
        .lines()
        .filter_map(|line| line.split_once(':'))
        .flat_map(|(_, row)| {
            row.split_whitespace()
                .map(|n| n.parse::<f64>().expect("a number"))
        })
        .collect();
    assert_eq!(numbers.len(), 9, "{matrix}");
    numbers[0] * numbers[4] - numbers[1] * numbers[3] < 0.0
}

pub fn run_ffprobe(args: &[&str]) -> String {
    let ran = Command::new(tools().ffprobe)
        .args(args)
        .output()
        .expect(MISSING);
    assert!(
        ran.status.success(),
        "ffprobe {args:?}: {}",
        String::from_utf8_lossy(&ran.stderr)
    );
    String::from_utf8_lossy(&ran.stdout).into_owned()
}

/// What ffprobe answers of `file`, its streams and its format.
pub fn probe(file: &Path) -> Value {
    let text = run_ffprobe(&[
        "-v",
        "error",
        "-print_format",
        "json",
        "-show_format",
        "-show_streams",
        s(file),
    ]);
    serde_json::from_str(&text).expect("ffprobe's JSON")
}

/// The streams of this `codec_type`.
pub fn streams(probed: &Value, kind: &str) -> Vec<Value> {
    probed["streams"]
        .as_array()
        .expect("streams")
        .iter()
        .filter(|s| s["codec_type"] == kind)
        .cloned()
        .collect()
}

/// That the only stream of `kind` has `field` at `value`; an empty value is
/// a field absent or `unknown`.
fn check(probed: &Value, file: &Path, kind: &str, field: &str, value: &str) {
    let found = streams(probed, kind);
    assert_eq!(found.len(), 1, "{file:?}: one {kind} stream");
    let actual = found[0][field].as_str().unwrap_or("");
    let actual = if actual == "unknown" { "" } else { actual };
    assert_eq!(actual, value, "{file:?}: {kind} {field}");
}

/// The types of side data on the first frame of the first video stream.
pub fn first_frame_side_data(file: &Path) -> Vec<String> {
    let text = run_ffprobe(&[
        "-v",
        "error",
        "-select_streams",
        "v:0",
        "-read_intervals",
        "%+#1",
        "-show_entries",
        "frame_side_data=side_data_type",
        "-print_format",
        "json",
        s(file),
    ]);
    let probed: Value = serde_json::from_str(&text).expect("ffprobe's JSON");
    probed["frames"]
        .as_array()
        .and_then(|frames| frames.first())
        .and_then(|frame| frame["side_data_list"].as_array())
        .map(|list| {
            list.iter()
                .filter_map(|d| d["side_data_type"].as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

/// The mean Y of each frame of `file`, 0 to 255 in 8 bits, from
/// `signalstats`: the `lavfi.signalstats.YAVG=<n>` lines that `metadata`
/// prints on the error output. No path goes into a filter.
pub fn luma_means(file: &Path) -> Vec<f64> {
    let ran = Command::new(tools().ffmpeg)
        .args(["-hide_banner", "-nostats", "-nostdin", "-v", "info", "-i"])
        .arg(file)
        .args([
            "-vf",
            "signalstats,metadata=mode=print:key=lavfi.signalstats.YAVG",
            "-f",
            "null",
            "-",
        ])
        .output()
        .expect(MISSING);
    let said = String::from_utf8_lossy(&ran.stderr);
    assert!(ran.status.success(), "luma of {file:?}: {said}");
    let means: Vec<f64> = said
        .lines()
        .filter_map(|line| line.split_once("lavfi.signalstats.YAVG="))
        .map(|(_, n)| n.trim().parse().expect("a mean"))
        .collect();
    assert!(!means.is_empty(), "luma of {file:?}: {said}");
    means
}
