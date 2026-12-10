#[path = "support/clips.rs"]
mod clips;
#[path = "support/ranges.rs"]
mod ranges;
#[path = "support/raws.rs"]
mod raws;
mod support;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use engine::api::{Asset, Client, Credentials, Job, Kind};
use engine::cache::Cache;
use engine::download::Pacing;
use engine::host::Host;
use engine::job::{Encoders, JobContext, Outcome, Progress, Waits, run_job_with};
use engine::settings::JobLimits;
use engine::video::Encoder;
use serde_json::{Value, json};
use support::Pictures;
use tokio_util::sync::CancellationToken;
use url::Url;
use uuid::Uuid;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

const KEY: &str = "lk_secret_key_value";
const JOB: u128 = 100;

struct FakeHost(u64);

impl Host for FakeHost {
    fn free_space(&self, _dir: &Path) -> std::io::Result<u64> {
        Ok(self.0)
    }
    fn keep_awake(&self, _on: bool) {}
}

fn waits() -> Waits {
    Waits {
        server_unit: Duration::from_millis(5),
        transfer: Pacing {
            retry_unit: Duration::from_millis(5),
            idle_limit: Duration::from_millis(500),
        },
    }
}

fn long_waits() -> Waits {
    Waits {
        server_unit: Duration::from_secs(30),
        transfer: Pacing {
            retry_unit: Duration::from_secs(30),
            idle_limit: Duration::from_secs(60),
        },
    }
}

fn route(action: &str) -> String {
    format!("/library/transcoder/jobs/{}/{action}", Uuid::from_u128(JOB))
}

fn job(kind: Kind, size: u64, settings: Value) -> Job {
    Job {
        id: Uuid::from_u128(JOB),
        kind,
        recipe_name: "web".into(),
        settings,
        asset: Asset {
            id: Uuid::from_u128(200),
            name: "a.jpg".into(),
            size,
            content_type: "image/jpeg".into(),
            object_id: Uuid::from_u128(300),
        },
    }
}

fn webp(max_bytes: u64) -> Value {
    json!({ "maxWidth": 800, "maxHeight": 800, "maxBytes": max_bytes, "format": "WEBP" })
}

fn h264(max_side: u32, quality: u8) -> Value {
    json!({ "maxWidth": max_side, "maxHeight": max_side, "codec": "H264", "quality": quality })
}

fn as_video(mut job: Job) -> Job {
    job.kind = Kind::Video;
    job.asset.name = "clip.mp4".into();
    job.asset.content_type = "video/mp4".into();
    job
}

struct World {
    server: MockServer,
    ctx: JobContext,
    _dir: tempfile::TempDir,
    pics: Pictures,
}

async fn world_with(free: u64, limit: Duration) -> World {
    let server = MockServer::start().await;
    let client = Client::with_timeout(
        Credentials {
            server: Url::parse(&server.uri()).unwrap(),
            key: KEY.into(),
            account: "ana".into(),
        },
        limit,
    );
    let dir = tempfile::tempdir().unwrap();
    let ctx = JobContext {
        client,
        cache: Cache::open(dir.path()).unwrap(),
        tools: support::tools(),
        host: Arc::new(FakeHost(free)),
        data_dir: dir.path().to_owned(),
        scratch_dir: dir.path().to_owned(),
        work_dir: dir.path().join("work"),
        encoders: Encoders::default(),
        limits: Mutex::new(JobLimits::NONE),
    };
    World {
        server,
        ctx,
        _dir: dir,
        pics: Pictures::new(),
    }
}

async fn world() -> World {
    world_with(1 << 40, Duration::from_secs(2)).await
}

impl World {
    async fn answer(&self, action: &str, status: u16, body: Value) {
        Mock::given(method("POST"))
            .and(path(route(action)))
            .respond_with(ResponseTemplate::new(status).set_body_json(body))
            .mount(&self.server)
            .await;
    }

    /// The source is served by the bucket; answers the job for it.
    async fn original(&self, file: &Path, settings: Value) -> Job {
        self.original_with(file, settings, json!({})).await
    }

    /// `original`, with `extra` in the answer of `source`.
    async fn original_with(&self, file: &Path, settings: Value, extra: Value) -> Job {
        let bytes = std::fs::read(file).unwrap();
        let mut answer = json!({
            "url": format!("{}/bucket/original?sig=SECRET_SIG", self.server.uri()),
            "objectId": Uuid::from_u128(300),
            "size": bytes.len(),
        });
        answer
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        self.answer("source", 200, answer).await;
        Mock::given(method("GET"))
            .and(path("/bucket/original"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(bytes.clone()))
            .mount(&self.server)
            .await;
        job(Kind::Image, bytes.len() as u64, settings)
    }

    async fn single_plan(&self) {
        self.answer(
            "output",
            200,
            json!({ "upload": {
                "url": format!("{}/bucket/result?sig=SECRET_SIG", self.server.uri()),
                "headers": { "Content-Type": "image/webp", "If-None-Match": "*" },
                "partBytes": 0, "parts": 0,
            }}),
        )
        .await;
        Mock::given(method("PUT"))
            .and(path("/bucket/result"))
            .respond_with(ResponseTemplate::new(200))
            .mount(&self.server)
            .await;
    }

    async fn requests(&self, verb: &str, route: &str) -> Vec<Request> {
        self.server
            .received_requests()
            .await
            .unwrap()
            .into_iter()
            .filter(|r| r.method.as_str() == verb && r.url.path() == route)
            .collect()
    }

    async fn run(&self, job: &Job) -> Outcome {
        let progress = Progress::default();
        let cancel = CancellationToken::new();
        let waits = waits();
        let call = run_job_with(&self.ctx, job, &progress, &cancel, &waits);
        tokio::time::timeout(Duration::from_secs(10), call)
            .await
            .expect("the job ends")
    }

    fn work_files(&self) -> Vec<PathBuf> {
        match std::fs::read_dir(&self.ctx.work_dir) {
            Ok(entries) => entries.map(|e| e.unwrap().path()).collect(),
            Err(_) => Vec::new(),
        }
    }
}

fn body_of(request: &Request) -> Value {
    serde_json::from_slice(&request.body).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn image_job_from_source_to_done() {
    let _encodes = support::heavy().await;
    let w = world().await;
    let photo = w.pics.photo(1600, 1200);
    let the_job = w.original(&photo, webp(1_000_000)).await;
    w.single_plan().await;
    w.answer("done", 200, json!({ "variant": {} })).await;

    let progress = Arc::new(Progress::default());
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let stop = Arc::new(AtomicBool::new(false));
    let sampler = {
        let (progress, seen, stop) = (progress.clone(), seen.clone(), stop.clone());
        tokio::spawn(async move {
            while !stop.load(Ordering::SeqCst) {
                seen.lock().unwrap().push(progress.percent());
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        })
    };
    let outcome = run_job_with(
        &w.ctx,
        &the_job,
        &progress,
        &CancellationToken::new(),
        &waits(),
    )
    .await;
    stop.store(true, Ordering::SeqCst);
    sampler.await.unwrap();
    let Outcome::Done {
        encoder,
        variant_bytes,
    } = outcome
    else {
        panic!("not done: {outcome:?}");
    };
    assert_eq!(encoder, None);

    assert_eq!(w.requests("POST", &route("source")).await.len(), 1);
    assert_eq!(w.requests("GET", "/bucket/original").await.len(), 1);
    let output = w.requests("POST", &route("output")).await;
    assert_eq!(output.len(), 1);
    let output = body_of(&output[0]);
    assert_eq!(output["contentType"], "image/webp");
    assert_eq!(output["width"], 800);
    assert_eq!(output["height"], 600);
    let puts = w.requests("PUT", "/bucket/result").await;
    assert_eq!(puts.len(), 1);
    let sent = &puts[0].body;
    assert_eq!(&sent[..4], b"RIFF");
    assert_eq!(&sent[8..12], b"WEBP");
    assert!(sent.len() <= 1_000_000, "{} bytes", sent.len());
    assert_eq!(output["size"], sent.len());
    assert_eq!(
        variant_bytes,
        sent.len() as u64,
        "the size of the variant sent"
    );
    assert_eq!(w.requests("POST", &route("done")).await.len(), 1);
    assert!(w.requests("POST", &route("fail")).await.is_empty());
    // A source without `hashWanted` wants none.
    assert!(w.requests("POST", &route("source-hash")).await.is_empty());

    let seen = seen.lock().unwrap();
    assert!(
        seen.windows(2).all(|p| p[0] <= p[1]),
        "progress fell: {seen:?}"
    );
    assert!(seen.iter().all(|p| *p <= 100));
    assert_eq!(progress.percent(), 100);
    assert!(w.work_files().is_empty(), "{:?}", w.work_files());
}

/// A phone's HEIC is an image job like any other, of an ordinary recipe
/// too: FFmpeg decodes it whole and upright before libvips sizes it.
#[tokio::test(flavor = "multi_thread")]
async fn an_ordinary_image_job_of_a_heic_is_done() {
    let _encodes = support::heavy().await;
    let w = world().await;
    let heic = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/tiled.heic");
    let the_job = w.original(&heic, webp(1_000_000)).await;
    w.single_plan().await;
    w.answer("done", 200, json!({ "variant": {} })).await;
    let outcome = w.run(&the_job).await;
    assert!(matches!(outcome, Outcome::Done { .. }), "{outcome:?}");
    let output = w.requests("POST", &route("output")).await;
    let output = body_of(&output[0]);
    assert_eq!(
        (output["width"].clone(), output["height"].clone()),
        (json!(240), json!(320))
    );
    assert!(w.work_files().is_empty(), "{:?}", w.work_files());
}

/// The position of the first request to `route` among all the server got.
async fn order_of(w: &World, route: &str) -> usize {
    let seen = w.server.received_requests().await.unwrap();
    seen.iter()
        .position(|r| r.url.path() == route)
        .unwrap_or_else(|| panic!("no request to {route}"))
}

#[tokio::test(flavor = "multi_thread")]
async fn the_hash_of_a_downloaded_original_is_sent_when_wanted() {
    let _encodes = support::heavy().await;
    let w = world().await;
    let photo = w.pics.photo(400, 300);
    let the_job = w
        .original_with(&photo, webp(1_000_000), json!({ "hashWanted": true }))
        .await;
    w.single_plan().await;
    w.answer("source-hash", 204, json!({})).await;
    w.answer("done", 200, json!({ "variant": {} })).await;
    let outcome = w.run(&the_job).await;
    assert!(matches!(outcome, Outcome::Done { .. }), "{outcome:?}");
    let sent = w.requests("POST", &route("source-hash")).await;
    assert_eq!(sent.len(), 1);
    let bytes = std::fs::read(&photo).unwrap();
    assert_eq!(
        body_of(&sent[0]),
        json!({ "hash": engine::hash::content_hash(&bytes) })
    );
    // Before `done`, after which the job is no longer the app's.
    assert!(order_of(&w, &route("source-hash")).await < order_of(&w, &route("done")).await);
    assert_eq!(w.requests("GET", "/bucket/original").await.len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn no_hash_is_sent_when_none_is_wanted() {
    let _encodes = support::heavy().await;
    let w = world().await;
    let photo = w.pics.photo(400, 300);
    let the_job = w
        .original_with(&photo, webp(1_000_000), json!({ "hashWanted": false }))
        .await;
    w.single_plan().await;
    w.answer("source-hash", 204, json!({})).await;
    w.answer("done", 200, json!({ "variant": {} })).await;
    let outcome = w.run(&the_job).await;
    assert!(matches!(outcome, Outcome::Done { .. }), "{outcome:?}");
    assert!(w.requests("POST", &route("source-hash")).await.is_empty());
}

/// An original on a drive is read once more for its hash. A server without
/// the route answers 404 (or 405): the job goes on to `done` all the same.
#[tokio::test(flavor = "multi_thread")]
async fn the_hash_of_an_original_on_a_drive_is_read_and_a_refusal_is_let_go() {
    let _encodes = support::heavy().await;
    for status in [404, 405, 500] {
        let w = world().await;
        let photo = w.pics.photo(400, 300);
        let size = std::fs::metadata(&photo).unwrap().len();
        w.answer(
            "source",
            200,
            json!({
                "drive": { "path": photo.to_string_lossy() },
                "objectId": Uuid::from_u128(300),
                "size": size,
                "hashWanted": true,
            }),
        )
        .await;
        w.single_plan().await;
        w.answer("source-hash", status, json!({ "error": "not_found" }))
            .await;
        w.answer("done", 200, json!({ "variant": {} })).await;
        let outcome = w.run(&job(Kind::Image, size, webp(1_000_000))).await;
        assert!(
            matches!(outcome, Outcome::Done { .. }),
            "{status}: {outcome:?}"
        );
        let sent = w.requests("POST", &route("source-hash")).await;
        assert_eq!(sent.len(), 1, "sent once, never again: {status}");
        let bytes = std::fs::read(&photo).unwrap();
        assert_eq!(
            body_of(&sent[0]),
            json!({ "hash": engine::hash::content_hash(&bytes) })
        );
        assert!(w.requests("POST", &route("fail")).await.is_empty());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_job_works_to_the_limits_of_its_context() {
    let _encodes = support::heavy().await;
    let w = world().await;
    *w.ctx.limits.lock().unwrap() = JobLimits {
        max_pixels: Some(1_000_000),
        ..JobLimits::NONE
    };
    let the_job = w.original(&w.pics.photo(2000, 1500), webp(1_000_000)).await;
    w.answer("fail", 204, json!({})).await;
    assert_eq!(
        w.run(&the_job).await,
        Outcome::Failed {
            reason: "unsupported_input".into(),
            detail: "the picture is too large (2000 by 1500)".into(),
            reported: true,
        }
    );
    assert!(w.requests("POST", &route("output")).await.is_empty());
    assert!(w.work_files().is_empty(), "{:?}", w.work_files());
}

#[tokio::test(flavor = "multi_thread")]
async fn video_job_from_source_to_done() {
    let _encodes = support::heavy().await;
    let clips = clips::Clips::new();

    // H.264 inside 320 by 320 at quality 60: the 640 by 360 clip becomes 320 by 180.
    let w = world().await;
    let the_job = as_video(w.original(&clips.base(), h264(320, 60)).await);
    w.single_plan().await;
    w.answer("done", 200, json!({ "variant": {} })).await;
    let progress = Progress::default();
    let outcome = run_job_with(
        &w.ctx,
        &the_job,
        &progress,
        &CancellationToken::new(),
        &waits(),
    )
    .await;
    let Outcome::Done {
        encoder,
        variant_bytes,
    } = outcome
    else {
        panic!("not done: {outcome:?}");
    };
    assert_eq!(encoder, Some(Encoder::Software));
    assert_eq!(progress.percent(), 100);
    let output = w.requests("POST", &route("output")).await;
    assert_eq!(output.len(), 1);
    let output = body_of(&output[0]);
    assert_eq!(output["contentType"], "video/mp4");
    assert_eq!(output["width"], 320);
    assert_eq!(output["height"], 180);
    let puts = w.requests("PUT", "/bucket/result").await;
    assert_eq!(puts.len(), 1);
    let sent = &puts[0].body;
    // An MP4 begins with its `ftyp` box.
    assert_eq!(&sent[4..8], b"ftyp");
    assert_eq!(output["size"], sent.len());
    assert_eq!(
        variant_bytes,
        sent.len() as u64,
        "the size of the variant sent"
    );
    assert_eq!(w.requests("POST", &route("done")).await.len(), 1);
    assert!(w.requests("POST", &route("fail")).await.is_empty());
    assert!(w.work_files().is_empty(), "{:?}", w.work_files());

    let w = world().await;
    let the_job = as_video(w.original(&clips.interlaced(), h264(320, 60)).await);
    w.single_plan().await;
    w.answer("fail", 204, json!({})).await;
    assert_eq!(
        w.run(&the_job).await,
        Outcome::Failed {
            reason: "unsupported_input".into(),
            detail: "interlaced video".into(),
            reported: true,
        }
    );
    let fails = w.requests("POST", &route("fail")).await;
    assert_eq!(fails.len(), 1);
    assert_eq!(
        body_of(&fails[0]),
        json!({ "reason": "unsupported_input", "detail": "interlaced video" })
    );
    assert!(w.requests("POST", &route("output")).await.is_empty());
    assert!(w.requests("PUT", "/bucket/result").await.is_empty());
    assert!(w.work_files().is_empty(), "{:?}", w.work_files());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_video_with_a_gpu_the_machine_lacks_is_made_in_software() {
    let _encodes = support::heavy().await;
    // NVENC is what the engine found, but this machine cannot run it (the
    // Mac's FFmpeg has no NVENC, the Windows runner no NVIDIA card): the GPU
    // run fails, the video is made again in software, and the job says so.
    let clips = clips::Clips::new();
    let w = world().await;
    w.ctx.encoders.found(Encoder::Nvenc);
    let the_job = as_video(w.original(&clips.base(), h264(320, 60)).await);
    w.single_plan().await;
    w.answer("done", 200, json!({ "variant": {} })).await;
    let progress = Arc::new(Progress::default());
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let stop = Arc::new(AtomicBool::new(false));
    let sampler = {
        let (progress, seen, stop) = (progress.clone(), seen.clone(), stop.clone());
        tokio::spawn(async move {
            while !stop.load(Ordering::SeqCst) {
                seen.lock().unwrap().push(progress.percent());
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        })
    };
    let outcome = run_job_with(
        &w.ctx,
        &the_job,
        &progress,
        &CancellationToken::new(),
        &waits(),
    )
    .await;
    stop.store(true, Ordering::SeqCst);
    sampler.await.unwrap();
    let puts = w.requests("PUT", "/bucket/result").await;
    assert_eq!(puts.len(), 1);
    assert_eq!(
        outcome,
        Outcome::Done {
            encoder: Some(Encoder::Software),
            variant_bytes: puts[0].body.len() as u64,
        }
    );
    // Two runs: the GPU's, which failed and is counted, then the software's.
    assert_eq!(w.ctx.encoders.gpu_failures(), 1);
    assert_eq!(w.ctx.encoders.for_a_job(), Some(Encoder::Nvenc));
    let seen = seen.lock().unwrap().clone();
    assert!(
        seen.windows(2).all(|p| p[0] <= p[1]),
        "progress fell: {seen:?}"
    );
    assert_eq!(progress.percent(), 100);
    assert_eq!(w.requests("POST", &route("done")).await.len(), 1);
    assert!(w.work_files().is_empty(), "{:?}", w.work_files());
}

#[test]
fn a_gpu_that_fails_its_count_in_a_row_is_given_up() {
    let encoders = Encoders::default();
    encoders.found(Encoder::Qsv);
    encoders.set_gpu_failures(Some(3));
    assert_eq!(encoders.for_a_job(), Some(Encoder::Qsv));
    assert!(!encoders.gpu_given_up());
    encoders.gpu_ended(false);
    encoders.gpu_ended(false);
    assert_eq!(encoders.for_a_job(), Some(Encoder::Qsv));
    encoders.gpu_ended(true);
    assert_eq!(encoders.gpu_failures(), 0);
    encoders.gpu_ended(false);
    encoders.gpu_ended(false);
    assert_eq!(encoders.for_a_job(), Some(Encoder::Qsv));
    assert!(!encoders.gpu_given_up());
    // The third in a row: no job uses the GPU again in this run of the app,
    // whatever the switch says, and what was found is still named.
    encoders.gpu_ended(false);
    assert!(encoders.gpu_given_up());
    assert_eq!(encoders.for_a_job(), None);
    encoders.set_force_software(true);
    encoders.set_force_software(false);
    assert_eq!(encoders.for_a_job(), None);
    assert_eq!(encoders.gpu(), Some(Encoder::Qsv));
    encoders.set_gpu_failures(Some(4));
    assert!(!encoders.gpu_given_up());
    assert_eq!(encoders.for_a_job(), Some(Encoder::Qsv));
}

#[test]
fn with_no_count_set_the_gpu_is_never_given_up() {
    let encoders = Encoders::default();
    encoders.found(Encoder::Nvenc);
    // More failures in a row than the three the app once had built in.
    for _ in 0..10 {
        encoders.gpu_ended(false);
    }
    assert_eq!(encoders.gpu_failures(), 10);
    assert!(!encoders.gpu_given_up());
    assert_eq!(encoders.for_a_job(), Some(Encoder::Nvenc));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_video_without_room_for_its_encode_is_no_space() {
    let _encodes = support::heavy().await;
    // The original is in the cache, so the download's check of the space
    // never ran: the encode's own check finds less free than the original's
    // size, and no tool runs.
    let clips = clips::Clips::new();
    let w = world_with(0, Duration::from_secs(2)).await;
    let clip = clips.base();
    let size = std::fs::metadata(&clip).unwrap().len();
    let mut the_job = as_video(job(Kind::Video, size, h264(320, 60)));
    the_job.asset.object_id = Uuid::from_u128(300);
    std::fs::copy(&clip, w.ctx.cache.part_path(the_job.asset.object_id)).unwrap();
    w.ctx
        .cache
        .keep(the_job.asset.object_id, size, std::time::SystemTime::now())
        .unwrap();
    w.answer("fail", 204, json!({})).await;
    let detail = format!("needs {size} bytes free, has 0");
    assert_eq!(
        w.run(&the_job).await,
        Outcome::Failed {
            reason: "no_space".into(),
            detail: detail.clone(),
            reported: true,
        }
    );
    let fails = w.requests("POST", &route("fail")).await;
    assert_eq!(
        body_of(&fails[0]),
        json!({ "reason": "no_space", "detail": detail })
    );
    assert!(w.requests("POST", &route("source")).await.is_empty());
    assert!(w.requests("POST", &route("output")).await.is_empty());
    assert!(w.work_files().is_empty(), "{:?}", w.work_files());
}

#[tokio::test(flavor = "multi_thread")]
async fn job_failures_are_reported() {
    let _encodes = support::heavy().await;
    let failed = |reason: &str, detail: &str| Outcome::Failed {
        reason: reason.into(),
        detail: detail.into(),
        reported: true,
    };
    let fail_body = |reason: &str, detail: &str| json!({ "reason": reason, "detail": detail });

    let w = world().await;
    let ppm_detail = "not a JPEG, PNG, WebP, TIFF, GIF or AVIF image (ppmload)";
    let ppm = w.pics.file("p.ppm", b"P3\n1 1\n255\n0 0 0\n");
    let the_job = w.original(&ppm, webp(100_000)).await;
    w.answer("fail", 204, json!({})).await;
    assert_eq!(
        w.run(&the_job).await,
        failed("unsupported_input", ppm_detail)
    );
    let fails = w.requests("POST", &route("fail")).await;
    assert_eq!(fails.len(), 1);
    assert_eq!(
        body_of(&fails[0]),
        fail_body("unsupported_input", ppm_detail)
    );
    assert!(w.requests("POST", &route("output")).await.is_empty());
    assert!(w.work_files().is_empty());

    let w = world_with(0, Duration::from_secs(2)).await;
    let the_job = w.original(&w.pics.flat(64, 48), webp(100_000)).await;
    w.answer("fail", 204, json!({})).await;
    let Outcome::Failed { reason, .. } = w.run(&the_job).await else {
        panic!("expected Failed")
    };
    assert_eq!(reason, "no_space");
    let fails = w.requests("POST", &route("fail")).await;
    assert_eq!(body_of(&fails[0])["reason"], "no_space");
    assert!(w.requests("GET", "/bucket/original").await.is_empty());

    let w = world().await;
    w.answer("fail", 204, json!({})).await;
    let video = job(Kind::Video, 10, json!({ "maxWidth": 320, "codec": "VP9" }));
    assert_eq!(
        w.run(&video).await,
        failed("encoder_error", "settings the app cannot read")
    );
    let fails = w.requests("POST", &route("fail")).await;
    assert_eq!(
        body_of(&fails[0]),
        fail_body("encoder_error", "settings the app cannot read")
    );
    assert!(w.requests("POST", &route("source")).await.is_empty());

    let w = world().await;
    w.answer("fail", 204, json!({})).await;
    let other = "this version of the app cannot do this kind of job";
    assert_eq!(
        w.run(&job(Kind::Other, 10, json!({}))).await,
        failed("unsupported_input", other)
    );
    assert!(w.requests("POST", &route("source")).await.is_empty());

    let w = world().await;
    w.answer("fail", 204, json!({})).await;
    let odd = job(Kind::Image, 10, json!({ "maxWidth": "wide" }));
    assert_eq!(
        w.run(&odd).await,
        failed("encoder_error", "settings the app cannot read")
    );
    assert!(w.requests("POST", &route("source")).await.is_empty());

    // `output` refused for a reason the server failed the job with: no `fail`.
    let w = world().await;
    let the_job = w.original(&w.pics.flat(64, 48), webp(100_000)).await;
    w.answer("output", 409, json!({ "error": "location_disabled" }))
        .await;
    w.answer("fail", 204, json!({})).await;
    assert_eq!(w.run(&the_job).await, failed("location_disabled", ""));
    assert!(w.requests("POST", &route("fail")).await.is_empty());
    assert!(w.work_files().is_empty());

    // `source` answering 404: the job is no longer the app's.
    let w = world().await;
    w.answer("source", 404, json!({ "error": "not_found" }))
        .await;
    w.answer("fail", 204, json!({})).await;
    let outcome = w.run(&job(Kind::Image, 10, webp(100_000))).await;
    assert_eq!(outcome, Outcome::Gone);
    assert!(outcome.unreported());
    assert!(w.requests("POST", &route("fail")).await.is_empty());

    let w = world().await;
    w.answer("fail", 404, json!({ "error": "not_found" })).await;
    assert_eq!(w.run(&job(Kind::Other, 10, json!({}))).await, Outcome::Gone);

    for (status, body) in [
        (400, json!({ "error": "invalid_detail" })),
        (409, json!({ "error": "job_not_running" })),
    ] {
        let w = world().await;
        w.answer("fail", status, body).await;
        let outcome = w.run(&job(Kind::Other, 10, json!({}))).await;
        assert_eq!(
            outcome,
            Outcome::Failed {
                reason: "unsupported_input".into(),
                detail: other.into(),
                reported: false,
            },
            "{status}"
        );
        assert!(outcome.unreported());
    }

    let w = world().await;
    w.answer("source", 401, json!({ "error": "unauthorized" }))
        .await;
    assert_eq!(
        w.run(&job(Kind::Image, 10, webp(100_000))).await,
        Outcome::Unauthorized
    );
    assert!(w.requests("POST", &route("fail")).await.is_empty());
}

#[tokio::test]
async fn an_unknown_metadata_setting_fails_the_job() {
    for (value, detail) in [
        (
            json!("DROP"),
            "a metadata setting the app does not know (DROP)",
        ),
        (json!(3), "a metadata setting the app does not know (3)"),
        // Settings without the field are `KEEP`; `null` is a value, which
        // the server never sends.
        (
            serde_json::Value::Null,
            "a metadata setting the app does not know (null)",
        ),
        (
            json!("a b\n<c>"),
            "a metadata setting the app does not know (abc)",
        ),
    ] {
        let w = world().await;
        w.answer("fail", 204, json!({})).await;
        let mut settings = webp(100_000);
        settings["metadata"] = value;
        let the_job = job(Kind::Image, 10, settings);
        assert_eq!(
            w.run(&the_job).await,
            Outcome::Failed {
                reason: "encoder_error".into(),
                detail: detail.into(),
                reported: true,
            }
        );
        let fails = w.requests("POST", &route("fail")).await;
        assert_eq!(
            body_of(&fails[0]),
            json!({ "reason": "encoder_error", "detail": detail })
        );
        assert!(w.requests("POST", &route("source")).await.is_empty());
        assert!(w.requests("GET", "/bucket/original").await.is_empty());
    }
}

/// Fails the route once for each status, each one the job waits out (a 5xx, a
/// timeout's 408, a 429).
async fn away(w: &World, action: &str, statuses: &[u16]) {
    for status in statuses {
        Mock::given(method("POST"))
            .and(path(route(action)))
            .respond_with(ResponseTemplate::new(*status))
            .up_to_n_times(1)
            .with_priority(1)
            .mount(&w.server)
            .await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_server_away_then_back_ends_in_done() {
    let _encodes = support::heavy().await;
    let w = world().await;
    away(&w, "source", &[503, 503, 429]).await;
    away(&w, "output", &[502, 408]).await;
    away(&w, "done", &[503, 503, 503, 503]).await;
    let the_job = w.original(&w.pics.flat(64, 48), webp(100_000)).await;
    w.single_plan().await;
    w.answer("done", 200, json!({ "variant": {} })).await;
    let progress = Progress::default();
    let outcome = run_job_with(
        &w.ctx,
        &the_job,
        &progress,
        &CancellationToken::new(),
        &waits(),
    )
    .await;
    let puts = w.requests("PUT", "/bucket/result").await;
    assert_eq!(puts.len(), 1);
    assert_eq!(
        outcome,
        Outcome::Done {
            encoder: None,
            variant_bytes: puts[0].body.len() as u64,
        }
    );
    assert_eq!(progress.percent(), 100);
    assert_eq!(w.requests("POST", &route("source")).await.len(), 4);
    assert_eq!(w.requests("POST", &route("output")).await.len(), 3);
    // Four that got no answer, and exactly one that succeeded.
    assert_eq!(w.requests("POST", &route("done")).await.len(), 5);
    assert!(w.requests("POST", &route("fail")).await.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_done_whose_answer_was_lost_is_not_reported() {
    // Its bound is the client's 300 milliseconds: no encode runs beside it.
    let _encodes = support::alone().await;
    // The first `done` is answered after the client's limit; the second finds the job DONE.
    let w = world_with(1 << 40, Duration::from_millis(300)).await;
    Mock::given(method("POST"))
        .and(path(route("done")))
        .respond_with(ResponseTemplate::new(200).set_delay(Duration::from_millis(600)))
        .up_to_n_times(1)
        .with_priority(1)
        .mount(&w.server)
        .await;
    w.answer("done", 404, json!({ "error": "not_found" })).await;
    w.answer("fail", 204, json!({})).await;
    let the_job = w.original(&w.pics.flat(64, 48), webp(100_000)).await;
    w.single_plan().await;
    let progress = Progress::default();
    let outcome = run_job_with(
        &w.ctx,
        &the_job,
        &progress,
        &CancellationToken::new(),
        &waits(),
    )
    .await;
    assert_eq!(outcome, Outcome::Gone);
    assert_eq!(w.requests("POST", &route("done")).await.len(), 2);
    assert!(w.requests("POST", &route("fail")).await.is_empty());
    assert!(progress.percent() < 100);
    assert!(w.work_files().is_empty());
}

/// Answers `status` (after `delay`) once it has said that the request came and
/// whether the job's work directory was there then.
struct Signals {
    status: u16,
    delay: Duration,
    work: PathBuf,
    work_was_there: Arc<AtomicBool>,
    seen: Arc<tokio::sync::Notify>,
}

impl Respond for Signals {
    fn respond(&self, _: &Request) -> ResponseTemplate {
        self.work_was_there
            .store(self.work.is_dir(), Ordering::SeqCst);
        self.seen.notify_one();
        ResponseTemplate::new(self.status).set_delay(self.delay)
    }
}

fn signals(
    w: &World,
    status: u16,
    delay: Duration,
) -> (Signals, Arc<AtomicBool>, Arc<tokio::sync::Notify>) {
    let there = Arc::new(AtomicBool::new(false));
    let seen = Arc::new(tokio::sync::Notify::new());
    (
        Signals {
            status,
            delay,
            work: w.ctx.work_dir.join(Uuid::from_u128(JOB).to_string()),
            work_was_there: there.clone(),
            seen: seen.clone(),
        },
        there,
        seen,
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cancel_while_the_server_is_away_ends_the_job() {
    let w = world().await;
    let (responder, there, seen) = signals(&w, 503, Duration::ZERO);
    Mock::given(method("POST"))
        .and(path(route("source")))
        .respond_with(responder)
        .mount(&w.server)
        .await;
    w.answer("fail", 204, json!({})).await;
    let cancel = CancellationToken::new();
    let trigger = cancel.clone();
    tokio::spawn(async move {
        seen.notified().await;
        trigger.cancel();
    });
    let progress = Progress::default();
    let the_job = job(Kind::Image, 10, webp(100_000));
    let long = long_waits();
    let started = Instant::now();
    let call = run_job_with(&w.ctx, &the_job, &progress, &cancel, &long);
    let outcome = tokio::time::timeout(Duration::from_secs(3), call)
        .await
        .expect("the cancel ends the wait at once");
    assert_eq!(outcome, Outcome::Cancelled);
    assert!(started.elapsed() < Duration::from_secs(3));
    assert!(there.load(Ordering::SeqCst), "the work directory was made");
    assert!(w.work_files().is_empty());
    assert!(w.requests("POST", &route("fail")).await.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dropped_job_leaves_no_work_directory() {
    let w = world().await;
    w.answer(
        "source",
        200,
        json!({
            "url": format!("{}/bucket/original?sig=SECRET_SIG", w.server.uri()),
            "objectId": Uuid::from_u128(300),
            "size": 10,
        }),
    )
    .await;
    let (responder, there, seen) = signals(&w, 200, Duration::from_secs(60));
    Mock::given(method("GET"))
        .and(path("/bucket/original"))
        .respond_with(responder)
        .mount(&w.server)
        .await;
    let progress = Progress::default();
    let the_job = job(Kind::Image, 10, webp(100_000));
    let long = long_waits();
    let cancel = CancellationToken::new();
    let dropped = async {
        tokio::select! {
            _ = run_job_with(&w.ctx, &the_job, &progress, &cancel, &long) => panic!("the job cannot end"),
            () = seen.notified() => {}
        }
    };
    tokio::time::timeout(Duration::from_secs(5), dropped)
        .await
        .expect("the bucket is reached");
    assert!(there.load(Ordering::SeqCst), "the work directory was made");
    assert!(w.work_files().is_empty(), "{:?}", w.work_files());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_source_is_reported() {
    let w = world().await;
    w.answer("source", 409, json!({ "error": "location_disabled" }))
        .await;
    w.answer("fail", 204, json!({})).await;
    assert_eq!(
        w.run(&job(Kind::Image, 10, webp(100_000))).await,
        Outcome::Failed {
            reason: "download_failed".into(),
            detail: "location_disabled".into(),
            reported: true,
        }
    );
    let fails = w.requests("POST", &route("fail")).await;
    assert_eq!(fails.len(), 1);
    assert_eq!(
        body_of(&fails[0]),
        json!({ "reason": "download_failed", "detail": "location_disabled" })
    );
    assert_eq!(w.requests("POST", &route("source")).await.len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_answer_that_cannot_be_read_fails_the_job() {
    let _encodes = support::heavy().await;
    let unreadable = "the server's answer cannot be read";
    // `output`: asked once (each call would reserve an object), then reported.
    let w = world().await;
    let the_job = w.original(&w.pics.flat(64, 48), webp(100_000)).await;
    w.answer("output", 200, json!({ "upload": 5 })).await;
    w.answer("fail", 204, json!({})).await;
    assert_eq!(
        w.run(&the_job).await,
        Outcome::Failed {
            reason: "upload_failed".into(),
            detail: unreadable.into(),
            reported: true,
        }
    );
    assert_eq!(w.requests("POST", &route("output")).await.len(), 1);
    let fails = w.requests("POST", &route("fail")).await;
    assert_eq!(fails.len(), 1);
    assert_eq!(
        body_of(&fails[0]),
        json!({ "reason": "upload_failed", "detail": unreadable })
    );

    let w = world().await;
    w.answer("source", 200, json!({ "url": 5 })).await;
    w.answer("fail", 204, json!({})).await;
    assert_eq!(
        w.run(&job(Kind::Image, 10, webp(100_000))).await,
        Outcome::Failed {
            reason: "download_failed".into(),
            detail: unreadable.into(),
            reported: true,
        }
    );
    assert_eq!(w.requests("POST", &route("source")).await.len(), 1);
    assert_eq!(w.requests("POST", &route("fail")).await.len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failure_names_neither_the_data_nor_the_scratch_folder() {
    let w = world().await;
    let data = tempfile::tempdir().unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path().join("lightkeeper-transcoder");
    // A `vips` whose last word quotes a file of each folder, as a tool's
    // error line does; `vipsheader` is the real one.
    let stand_ins = tempfile::tempdir().unwrap();
    let sep = std::path::MAIN_SEPARATOR;
    let said = format!(
        "write: \"{}{sep}work\" or \"{}{sep}tools\"\n",
        root.display(),
        data.path().display()
    );
    let vips = stand_ins
        .path()
        .join(format!("vips{}", std::env::consts::EXE_SUFFIX));
    support::stand_in_at(&vips, "", &said, 1);
    let ctx = JobContext {
        client: Client::with_timeout(
            Credentials {
                server: Url::parse(&w.server.uri()).unwrap(),
                key: KEY.into(),
                account: "ana".into(),
            },
            Duration::from_secs(2),
        ),
        cache: Cache::open(&root).unwrap(),
        tools: engine::tools::Tools {
            vips,
            ..support::tools()
        },
        host: Arc::new(FakeHost(1 << 40)),
        data_dir: data.path().to_owned(),
        scratch_dir: root.clone(),
        work_dir: root.join("work"),
        encoders: Encoders::default(),
        limits: Mutex::new(JobLimits::NONE),
    };
    let the_job = w.original(&w.pics.flat(64, 48), webp(100_000)).await;
    w.answer("fail", 204, json!({})).await;
    let outcome = tokio::time::timeout(
        Duration::from_secs(10),
        run_job_with(
            &ctx,
            &the_job,
            &Progress::default(),
            &CancellationToken::new(),
            &waits(),
        ),
    )
    .await
    .expect("the job ends");
    let expected = format!("write: \"<scratch folder>{sep}work\" or \"<data folder>{sep}tools\"");
    assert_eq!(
        outcome,
        Outcome::Failed {
            reason: "encoder_error".into(),
            detail: expected.clone(),
            reported: true,
        }
    );
    let fails = w.requests("POST", &route("fail")).await;
    assert_eq!(
        body_of(&fails[0]),
        json!({ "reason": "encoder_error", "detail": expected })
    );
}

// Picture jobs: `THUMB`, `PREVIEW` and `SCRUB`, the contract's settings.

fn thumb() -> Value {
    json!({"maxWidth":512,"maxHeight":512,"maxBytes":80000,"format":"WEBP","metadata":"STRIP","sources":["IMAGE","RAW","VIDEO"],"frame":"MIDDLE"})
}

fn preview() -> Value {
    json!({"maxWidth":2048,"maxHeight":2048,"maxBytes":600000,"format":"WEBP","metadata":"STRIP","sources":["IMAGE","RAW","VIDEO"],"frame":"MIDDLE"})
}

fn scrub() -> Value {
    json!({"maxWidth":512,"maxHeight":512,"maxBytes":800000,"format":"WEBP","metadata":"STRIP","sources":["VIDEO"],"frames":20})
}

fn picture_job(name: &str, content_type: &str, size: u64, settings: Value) -> Job {
    let mut the_job = job(Kind::Image, size, settings);
    the_job.recipe_name = "THUMB".into();
    the_job.asset.name = name.into();
    the_job.asset.content_type = content_type.into();
    the_job
}

/// The sum of the lengths the `Range` headers of `gets` ask for.
fn asked_bytes(gets: &[Request]) -> u64 {
    ranges::asked(gets)
        .iter()
        .filter_map(|range| {
            let (first, last) = range.strip_prefix("bytes=")?.split_once('-')?;
            Some(last.parse::<u64>().ok()? - first.parse::<u64>().ok()? + 1)
        })
        .sum()
}

impl World {
    /// `source` answers the signed address, with `extra`, and the bucket
    /// answers it with `Ranges` of `bytes`.
    async fn ranged(&self, bytes: Vec<u8>, extra: Value) {
        self.ranged_with(ranges::Ranges::new(bytes), extra).await;
    }

    async fn ranged_with(&self, bucket: ranges::Ranges, extra: Value) {
        let mut answer = json!({
            "url": format!("{}/bucket/original?sig=SECRET_SIG", self.server.uri()),
            "objectId": Uuid::from_u128(300),
            "size": bucket.bytes.len(),
        });
        answer
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        self.answer("source", 200, answer).await;
        Mock::given(method("GET"))
            .and(path("/bucket/original"))
            .respond_with(bucket)
            .mount(&self.server)
            .await;
    }

    /// `source` answers the original on a drive, at `file`.
    async fn on_a_drive(&self, file: &Path, extra: Value) {
        let mut answer = json!({
            "drive": { "path": file.to_string_lossy() },
            "objectId": Uuid::from_u128(300),
            "size": std::fs::metadata(file).unwrap().len(),
        });
        answer
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        self.answer("source", 200, answer).await;
    }

    /// What the download cache holds.
    fn cache_files(&self) -> Vec<PathBuf> {
        match std::fs::read_dir(self.ctx.cache.dir()) {
            Ok(entries) => entries.map(|e| e.unwrap().path()).collect(),
            Err(_) => Vec::new(),
        }
    }
}

fn unsupported(detail: &str) -> Outcome {
    Outcome::Failed {
        reason: "unsupported_input".into(),
        detail: detail.into(),
        reported: true,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_raf_whose_own_picture_is_1600_px_makes_a_preview_of_1600_px() {
    let _encodes = support::heavy().await;
    let w = world().await;
    let jpeg = std::fs::read(w.pics.ramp(1600, 1067)).unwrap();
    let raf = raws::raf(&jpeg, 2_000_000);
    w.ranged(raf.clone(), json!({ "hashWanted": true })).await;
    w.single_plan().await;
    w.answer("done", 200, json!({"variant": {}})).await;
    let outcome = w
        .run(&picture_job(
            "DSCF0001.RAF",
            "image/x-raf",
            raf.len() as u64,
            preview(),
        ))
        .await;
    assert!(
        matches!(outcome, Outcome::Done { encoder: None, .. }),
        "{outcome:?}"
    );
    let output = body_of(&w.requests("POST", &route("output")).await[0]);
    assert_eq!(
        (output["width"].as_u64(), output["height"].as_u64()),
        (Some(1600), Some(1067))
    );
    assert!(output["size"].as_u64().unwrap() <= 600_000);
    let gets = w.requests("GET", "/bucket/original").await;
    assert!(
        ranges::asked(&gets).iter().all(|r| r.starts_with("bytes=")),
        "{:?}",
        ranges::asked(&gets)
    );
    // Not the 2 MB of raw data.
    assert!(asked_bytes(&gets) < jpeg.len() as u64 + 3 * 65_536);
    assert!(w.requests("POST", &route("source-hash")).await.is_empty());
    assert!(w.cache_files().is_empty(), "{:?}", w.cache_files());
    assert!(w.work_files().is_empty(), "{:?}", w.work_files());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_raw_with_no_jpeg_fails_unsupported_input() {
    let w = world().await;
    let nef = raws::no_jpeg();
    w.ranged(nef.clone(), json!({})).await;
    w.answer("fail", 204, json!({})).await;
    let outcome = w
        .run(&picture_job(
            "a.nef",
            "image/x-nikon-nef",
            nef.len() as u64,
            thumb(),
        ))
        .await;
    assert_eq!(outcome, unsupported(engine::raw::NO_PREVIEW));
    assert!(w.requests("POST", &route("output")).await.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_portrait_nef_comes_out_upright() {
    let _encodes = support::heavy().await;
    let w = world().await;
    let nef = raws::tiff_raw(
        raws::Family::Nef,
        &std::fs::read(w.pics.marked(1200, 800)).unwrap(),
        6,
    );
    // On a drive, read in place.
    let file = w.pics.file("DSC_0001.NEF", &nef);
    w.on_a_drive(&file, json!({ "hashWanted": true })).await;
    w.single_plan().await;
    w.answer("done", 200, json!({"variant": {}})).await;
    let outcome = w
        .run(&picture_job(
            "DSC_0001.NEF",
            "image/x-nikon-nef",
            nef.len() as u64,
            thumb(),
        ))
        .await;
    assert!(matches!(outcome, Outcome::Done { .. }), "{outcome:?}");
    let output = body_of(&w.requests("POST", &route("output")).await[0]);
    assert_eq!(
        (output["width"].as_u64(), output["height"].as_u64()),
        (Some(341), Some(512))
    );
    let sent = w.pics.file(
        "sent.webp",
        &w.requests("PUT", "/bucket/result").await[0].body,
    );
    let corner = support::pixel(&sent, 330, 5);
    assert!(
        corner[0] > 180.0 && corner[1] < 80.0,
        "the red block is top right: {corner:?}"
    );
    let other = support::pixel(&sent, 5, 5);
    assert!(other[0] < 180.0, "{other:?}");
    // A RAW is never read whole for its hash.
    assert!(w.requests("POST", &route("source-hash")).await.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cancel_during_a_ranged_read_stops_the_job() {
    let _alone = support::alone().await;
    let w = world().await;
    let jpeg = raws::jpeg_stub(1600, 1067);
    let raf = raws::raf(&jpeg, 200_000);
    let mut bucket = ranges::Ranges::new(raf.clone());
    bucket.delay = Some(Duration::from_secs(30));
    w.ranged_with(bucket, json!({})).await;
    w.answer("fail", 204, json!({})).await;
    let cancel = CancellationToken::new();
    let trigger = cancel.clone();
    let cancelled_at = Arc::new(Mutex::new(None));
    let at = cancelled_at.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(200)).await;
        *at.lock().unwrap() = Some(Instant::now());
        trigger.cancel();
    });
    let the_job = picture_job("DSCF0001.RAF", "image/x-raf", raf.len() as u64, thumb());
    let (progress, long) = (Progress::default(), long_waits());
    let call = run_job_with(&w.ctx, &the_job, &progress, &cancel, &long);
    let outcome = tokio::time::timeout(Duration::from_secs(5), call)
        .await
        .expect("the cancel ends the job");
    let ended = Instant::now();
    assert_eq!(outcome, Outcome::Cancelled);
    let cancelled_at = cancelled_at.lock().unwrap().expect("cancelled");
    assert!(
        ended - cancelled_at < Duration::from_secs(1),
        "{:?}",
        ended - cancelled_at
    );
    assert!(!w.requests("GET", "/bucket/original").await.is_empty());
    assert!(w.requests("POST", &route("fail")).await.is_empty());
    assert!(w.work_files().is_empty(), "{:?}", w.work_files());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_video_on_r2_is_read_by_ffmpeg_and_makes_its_strip() {
    let _encodes = support::heavy().await;
    let clips = clips::Clips::plain();
    let w = world().await;
    let clip = std::fs::read(clips.ramp_clip(10)).unwrap();
    w.ranged(clip.clone(), json!({ "hashWanted": true })).await;
    w.single_plan().await;
    w.answer("done", 200, json!({"variant": {}})).await;
    let outcome = w
        .run(&picture_job(
            "clip.mp4",
            "video/mp4",
            clip.len() as u64,
            scrub(),
        ))
        .await;
    assert!(
        matches!(outcome, Outcome::Done { encoder: None, .. }),
        "{outcome:?}"
    );
    let output = body_of(&w.requests("POST", &route("output")).await[0]);
    assert_eq!(
        (output["width"].as_u64(), output["height"].as_u64()),
        (Some(10240), Some(288))
    );
    assert!(output["size"].as_u64().unwrap() <= 800_000);
    let gets = w.requests("GET", "/bucket/original").await;
    assert!(
        ranges::asked(&gets).iter().all(|r| r.starts_with("bytes=")),
        "{:?}",
        ranges::asked(&gets)
    );
    assert!(w.requests("POST", &route("source-hash")).await.is_empty());
    assert!(w.cache_files().is_empty(), "{:?}", w.cache_files());
    assert!(w.work_files().is_empty(), "{:?}", w.work_files());
}

/// An FFmpeg that cannot read `https` (as `toolbox::reads_https` finds):
/// the video is downloaded whole into the work directory, never the cache,
/// and its hash, made as it came, is sent.
#[tokio::test(flavor = "multi_thread")]
async fn a_video_on_r2_is_downloaded_whole_for_an_ffmpeg_without_https() {
    let _encodes = support::heavy().await;
    let clips = clips::Clips::plain();
    let mut w = world().await;
    let stand_in = w.pics.dir().join(format!(
        "ffmpeg-without-https{}",
        std::env::consts::EXE_SUFFIX
    ));
    support::passing_on(
        &stand_in,
        &support::tools().ffmpeg,
        "Supported file protocols:\nInput:\n  file\n  pipe\nOutput:\n  file\n  pipe\n",
    );
    w.ctx.tools.ffmpeg = stand_in;
    let clip = std::fs::read(clips.ramp_clip(2)).unwrap();
    w.ranged(clip.clone(), json!({ "hashWanted": true })).await;
    w.single_plan().await;
    w.answer("source-hash", 204, json!({})).await;
    w.answer("done", 200, json!({"variant": {}})).await;
    let outcome = w
        .run(&picture_job(
            "clip.mp4",
            "video/mp4",
            clip.len() as u64,
            thumb(),
        ))
        .await;
    assert!(matches!(outcome, Outcome::Done { .. }), "{outcome:?}");
    let output = body_of(&w.requests("POST", &route("output")).await[0]);
    assert_eq!(
        (output["width"].as_u64(), output["height"].as_u64()),
        (Some(512), Some(288))
    );
    let gets = w.requests("GET", "/bucket/original").await;
    assert_eq!(ranges::asked(&gets), [""], "one GET of the whole file");
    let sent = w.requests("POST", &route("source-hash")).await;
    assert_eq!(
        body_of(&sent[0]),
        json!({ "hash": engine::hash::content_hash(&clip) })
    );
    assert!(w.cache_files().is_empty(), "{:?}", w.cache_files());
    assert!(w.work_files().is_empty(), "{:?}", w.work_files());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_zero_length_video_on_a_drive_fails_without_hanging() {
    let w = world().await;
    let file = w.pics.file("clip.mp4", b"");
    w.on_a_drive(&file, json!({})).await;
    w.answer("fail", 204, json!({})).await;
    let outcome = w
        .run(&picture_job("clip.mp4", "video/mp4", 0, thumb()))
        .await;
    assert_eq!(outcome, unsupported(engine::frames::NOT_VIDEO));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_drive_that_drops_for_a_moment_does_not_fail_a_picture_job() {
    let _encodes = support::heavy().await;
    let w = world().await;
    let photo = w.pics.photo(400, 300);
    let bytes = std::fs::read(&photo).unwrap();
    // The original is where `source` says only after the first try.
    let later = photo.with_file_name("back.jpg");
    w.answer(
        "source",
        200,
        json!({
            "drive": { "path": later.to_string_lossy() },
            "objectId": Uuid::from_u128(300),
            "size": bytes.len(),
        }),
    )
    .await;
    w.single_plan().await;
    w.answer("done", 200, json!({"variant": {}})).await;
    let back = tokio::spawn({
        let bytes = bytes.clone();
        async move {
            tokio::time::sleep(Duration::from_millis(2)).await;
            std::fs::write(later, bytes).unwrap();
        }
    });
    let outcome = w
        .run(&picture_job(
            "a.jpg",
            "image/jpeg",
            bytes.len() as u64,
            thumb(),
        ))
        .await;
    back.await.unwrap();
    assert!(matches!(outcome, Outcome::Done { .. }), "{outcome:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_whole_image_is_downloaded_hashed_and_never_cached() {
    let _encodes = support::heavy().await;
    let w = world().await;
    let photo = w.pics.photo(4000, 3000);
    let bytes = std::fs::read(&photo).unwrap();
    w.ranged(bytes.clone(), json!({ "hashWanted": true })).await;
    w.single_plan().await;
    w.answer("source-hash", 204, json!({})).await;
    w.answer("done", 200, json!({"variant": {}})).await;
    let outcome = w
        .run(&picture_job(
            "a.jpg",
            "image/jpeg",
            bytes.len() as u64,
            thumb(),
        ))
        .await;
    assert!(matches!(outcome, Outcome::Done { .. }), "{outcome:?}");
    let output = body_of(&w.requests("POST", &route("output")).await[0]);
    assert_eq!(
        (output["width"].as_u64(), output["height"].as_u64()),
        (Some(512), Some(384))
    );
    let put = &w.requests("PUT", "/bucket/result").await[0].body;
    assert!(put.len() <= 80_000, "{} bytes", put.len());
    assert_eq!((&put[..4], &put[8..12]), (&b"RIFF"[..], &b"WEBP"[..]));
    let gets = w.requests("GET", "/bucket/original").await;
    assert_eq!(ranges::asked(&gets), [""], "one GET of the whole file");
    let sent = w.requests("POST", &route("source-hash")).await;
    assert_eq!(sent.len(), 1);
    assert_eq!(
        body_of(&sent[0]),
        json!({ "hash": engine::hash::content_hash(&bytes) })
    );
    assert!(w.cache_files().is_empty(), "{:?}", w.cache_files());
    assert!(w.work_files().is_empty(), "{:?}", w.work_files());

    // The same on a drive: read in place, never read whole for its hash.
    let w = world().await;
    let photo = w.pics.photo(4000, 3000);
    let size = std::fs::metadata(&photo).unwrap().len();
    w.on_a_drive(&photo, json!({ "hashWanted": true })).await;
    w.single_plan().await;
    w.answer("done", 200, json!({"variant": {}})).await;
    let outcome = w
        .run(&picture_job("a.jpg", "image/jpeg", size, thumb()))
        .await;
    assert!(matches!(outcome, Outcome::Done { .. }), "{outcome:?}");
    let output = body_of(&w.requests("POST", &route("output")).await[0]);
    assert_eq!(
        (output["width"].as_u64(), output["height"].as_u64()),
        (Some(512), Some(384))
    );
    assert!(w.requests("POST", &route("source-hash")).await.is_empty());
    assert!(w.cache_files().is_empty(), "{:?}", w.cache_files());
}

/// Each try of a whole download asks `source` again: an address that has
/// expired by the second try is not used again.
#[tokio::test(flavor = "multi_thread")]
async fn each_try_of_a_whole_picture_download_asks_the_source_again() {
    let _encodes = support::heavy().await;
    let w = world().await;
    let photo = w.pics.photo(800, 600);
    let bytes = std::fs::read(&photo).unwrap();
    // The first answer of `source` names an address the bucket refuses.
    Mock::given(method("POST"))
        .and(path(route("source")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "url": format!("{}/bucket/expired?sig=OLD", w.server.uri()),
            "objectId": Uuid::from_u128(300),
            "size": bytes.len(),
        })))
        .up_to_n_times(1)
        .with_priority(1)
        .mount(&w.server)
        .await;
    Mock::given(method("GET"))
        .and(path("/bucket/expired"))
        .respond_with(ResponseTemplate::new(403))
        .mount(&w.server)
        .await;
    w.ranged(bytes.clone(), json!({})).await;
    w.single_plan().await;
    w.answer("done", 200, json!({"variant": {}})).await;
    let outcome = w
        .run(&picture_job(
            "a.jpg",
            "image/jpeg",
            bytes.len() as u64,
            thumb(),
        ))
        .await;
    assert!(matches!(outcome, Outcome::Done { .. }), "{outcome:?}");
    assert_eq!(w.requests("GET", "/bucket/expired").await.len(), 1);
    assert_eq!(w.requests("GET", "/bucket/original").await.len(), 1);
    assert_eq!(w.requests("POST", &route("source")).await.len(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_heic_picture_is_made_through_ffmpeg() {
    let _encodes = support::heavy().await;
    let w = world().await;
    let heic =
        std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/tiled.heic"))
            .unwrap();
    w.ranged(heic.clone(), json!({})).await;
    w.single_plan().await;
    w.answer("done", 200, json!({"variant": {}})).await;
    let outcome = w
        .run(&picture_job(
            "IMG_0001.HEIC",
            "image/heic",
            heic.len() as u64,
            preview(),
        ))
        .await;
    assert!(matches!(outcome, Outcome::Done { .. }), "{outcome:?}");
    let output = body_of(&w.requests("POST", &route("output")).await[0]);
    assert_eq!(
        (output["width"].as_u64(), output["height"].as_u64()),
        (Some(240), Some(320))
    );
    assert!(w.work_files().is_empty(), "{:?}", w.work_files());
}

#[tokio::test]
async fn a_picture_job_that_does_not_apply_or_cannot_be_read_fails() {
    let not_applicable = engine::picture::NOT_APPLICABLE;
    for (name, content_type, settings) in [
        ("a.jpg", "image/jpeg", scrub()),
        ("a.pdf", "application/pdf", thumb()),
    ] {
        let w = world().await;
        w.answer("fail", 204, json!({})).await;
        let outcome = w.run(&picture_job(name, content_type, 10, settings)).await;
        assert_eq!(outcome, unsupported(not_applicable), "{name}");
        assert!(w.requests("POST", &route("source")).await.is_empty());
    }

    let w = world().await;
    w.answer("fail", 204, json!({})).await;
    let mut settings = thumb();
    settings["frames"] = json!(0);
    let outcome = w
        .run(&picture_job("a.jpg", "image/jpeg", 10, settings))
        .await;
    assert_eq!(
        outcome,
        Outcome::Failed {
            reason: "encoder_error".into(),
            detail: "settings the app cannot read".into(),
            reported: true,
        }
    );
    assert!(w.requests("POST", &route("source")).await.is_empty());
}

/// A signed address in the clear, of a server elsewhere, is never read.
#[tokio::test]
async fn a_picture_job_never_reads_an_address_in_the_clear() {
    let w = world().await;
    w.answer(
        "source",
        200,
        json!({
            "url": "http://bucket.example/original?sig=SECRET_SIG",
            "objectId": Uuid::from_u128(300),
            "size": 10,
        }),
    )
    .await;
    w.answer("fail", 204, json!({})).await;
    let outcome = w
        .run(&picture_job("a.nef", "image/x-nikon-nef", 10, thumb()))
        .await;
    assert_eq!(
        outcome,
        Outcome::Failed {
            reason: "download_failed".into(),
            detail: "the storage's address is not secure".into(),
            reported: true,
        }
    );
}
