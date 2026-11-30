//! The engine against the real server: `scripts/e2e.sh` starts the server and
//! runs this test, which is ignored so that `cargo test` alone never needs it.
//! It prints progress words only: the log, the keys and the tokens stay out.

#[path = "support/clips.rs"]
mod clips;
#[path = "support/server.rs"]
mod server;
mod support;

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use engine::api::{ApiError, pair};
use engine::code::parse_code;
use engine::engine::{Config, Connection, Engine, ToolsPresent};
use engine::host::Host;
use engine::job::Stage;
use engine::tools::Tools;
use serde_json::json;
use server::{Server, Setup};

const EMAIL: &str = "transcoder-e2e@lk-e2e.test";
/// The prefix of this test's own inside the stand-in bucket.
const PREFIX: &str = "transcoder-e2e/";

struct PlentyOfSpace;

impl Host for PlentyOfSpace {
    fn free_space(&self, _dir: &Path) -> std::io::Result<u64> {
        Ok(1 << 40)
    }
    fn keep_awake(&self, _on: bool) {}
}

/// Width and height of an image file, by `vipsheader`, and its loader.
fn header(tools: &Tools, file: &Path, field: &str) -> String {
    let out = std::process::Command::new(&tools.vipsheader)
        .args(["-f", field])
        .arg(file)
        .output()
        .expect("vipsheader to run");
    assert!(out.status.success(), "vipsheader -f {field}");
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

/// The variants made of an asset: its list holds the original too.
async fn made_of(server: &Server, asset: &str) -> Vec<serde_json::Value> {
    let variants = server.variants(asset).await;
    variants
        .into_iter()
        .filter(|v| v["kind"] != "ORIGINAL")
        .collect()
}

#[tokio::test]
#[ignore = "needs the real server: run scripts/e2e.sh"]
async fn pairs_and_makes_an_image_and_a_video_variant() {
    let pictures = support::Pictures::new();
    let clips = clips::Clips::new();
    let tools = Tools::from_env();
    let server = Server::sign_in(Setup::from_env(), EMAIL).await;
    println!("signed in");

    let location = server.location("Transcoder e2e", PREFIX).await;
    let root = server.root("Transcoder e2e", &location).await;
    let photo = pictures.photo(1600, 1200);
    let asset = server.upload(&root, "p.jpg", "image/jpeg", &photo).await;
    let recipe = server
        .recipe(json!({
            "name": "WEB", "kind": "IMAGE", "private": false,
            "locationId": location,
            "settings": { "maxWidth": 800, "maxHeight": 800, "maxBytes": 200_000, "format": "WEBP" },
        }))
        .await;
    server.attach(&root, &recipe).await;
    let (transcoder, token) = server.transcoder("Studio PC").await;
    println!("set up");

    let code = format!("{}#{token}", server.api());
    let (credentials, paired) = pair(&parse_code(&code).expect("a pairing code"))
        .await
        .expect("pairing");
    assert_eq!(paired.name, "Studio PC");
    println!("paired");

    let data = tempfile::tempdir().expect("a data directory");
    let engine = Engine::start(
        Config {
            credentials: credentials.clone(),
            app_version: engine::VERSION.to_owned(),
            data_dir: data.path().to_owned(),
            scratch_dir: data.path().to_owned(),
            tools: tools.clone(),
            check_in_every: Duration::from_millis(500),
            tools_present: ToolsPresent::always(),
        },
        Arc::new(PlentyOfSpace),
    )
    .expect("the engine to start");

    assert_eq!(server.press(&root, &transcoder).await, 1);
    println!("pressed");

    let deadline = Instant::now() + Duration::from_secs(60);
    let variant = loop {
        let found = server
            .variants(&asset)
            .await
            .into_iter()
            .find(|v| v["name"] == "p__WEB.webp");
        if let Some(found) = found {
            break found;
        }
        assert!(Instant::now() < deadline, "no variant within 60 seconds");
        tokio::time::sleep(Duration::from_millis(500)).await;
    };
    println!("variant made");
    assert_eq!(variant["kind"], "IMAGE");
    assert_eq!(variant["recipeId"], recipe.as_str());
    assert_eq!(
        (variant["width"].as_u64(), variant["height"].as_u64()),
        (Some(800), Some(600))
    );
    let size = variant["size"].as_u64().expect("a size");
    assert!(size <= 200_000, "{size} bytes is over the limit");

    let bytes = server
        .download(variant["id"].as_str().expect("an id"))
        .await;
    assert_eq!(bytes.len() as u64, size);
    let file = data.path().join("downloaded.webp");
    std::fs::write(&file, &bytes).expect("written");
    assert!(header(&tools, &file, "vips-loader").starts_with("webp"));
    assert_eq!(header(&tools, &file, "width"), "800");
    assert_eq!(header(&tools, &file, "height"), "600");

    // The engine says it is there, with its version, and has nothing waiting.
    let mut seen = None;
    for _ in 0..40 {
        let list = server.transcoders().await;
        let mine = list.into_iter().find(|t| t["id"] == transcoder.as_str());
        if let Some(t) = mine.filter(|t| t["state"] == "ONLINE") {
            seen = Some(t);
            break;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    let seen = seen.expect("the transcoder to be ONLINE");
    assert_eq!(seen["appVersion"], engine::VERSION);
    assert_eq!(seen["waiting"], 0);
    assert!(
        seen.get("job").is_some_and(|job| job.is_null()),
        "a job is still running, or the answer has no job field"
    );

    // A second press finds nothing missing; the spent code is refused.
    assert_eq!(server.press(&root, &transcoder).await, 0);
    match pair(&parse_code(&code).expect("a pairing code")).await {
        Err(ApiError::Refused { status, code }) => {
            assert_eq!((status, code.as_str()), (400, "invalid_code"));
        }
        other => panic!("pairing again: {other:?}"),
    }

    // A video recipe that strips, on the same root: a clip is made at its
    // size without the source's metadata, an HDR clip is tone-mapped, and a
    // Matroska file is refused with what was found, the refusal counted.
    let clip = server
        .upload(&root, "clip.mp4", "video/mp4", &clips.base())
        .await;
    let hdr = server
        .upload(&root, "hdr.mp4", "video/mp4", &clips.pq())
        .await;
    let mkv = server
        .upload(&root, "clip.mkv", "video/x-matroska", &clips.mkv())
        .await;
    let hd = server
        .recipe(json!({
            "name": "HD", "kind": "VIDEO", "private": false,
            "locationId": location,
            "settings": {
                "maxWidth": 320, "maxHeight": 320, "codec": "H264", "quality": 60,
                "metadata": "STRIP",
            },
        }))
        .await;
    server.attach(&root, &hd).await;
    assert_eq!(server.press(&root, &transcoder).await, 3);
    println!("pressed for the videos");
    let deadline = Instant::now() + Duration::from_secs(120);
    let (video, tone_mapped, refused) = loop {
        let made = server
            .variants(&clip)
            .await
            .into_iter()
            .find(|v| v["name"] == "clip__HD.mp4");
        let tone_mapped = server
            .variants(&hdr)
            .await
            .into_iter()
            .find(|v| v["name"] == "hdr__HD.mp4");
        let refused = server
            .jobs(&transcoder, "FAILED")
            .await
            .into_iter()
            .find(|j| j["asset"]["id"] == mkv.as_str());
        if let (Some(made), Some(tone_mapped), Some(refused)) = (made, tone_mapped, refused) {
            break (made, tone_mapped, refused);
        }
        assert!(
            Instant::now() < deadline,
            "no video variants and refusal within 120 seconds"
        );
        tokio::time::sleep(Duration::from_millis(500)).await;
    };
    println!("video variant made");
    assert_eq!(video["kind"], "VIDEO");
    assert_eq!(video["recipeId"], hd.as_str());
    assert_eq!(
        (video["width"].as_u64(), video["height"].as_u64()),
        (Some(320), Some(180))
    );
    let bytes = server.download(video["id"].as_str().expect("an id")).await;
    let file = data.path().join("downloaded.mp4");
    std::fs::write(&file, &bytes).expect("written");
    let probed = clips::probe(&file);
    let streams = clips::streams(&probed, "video");
    assert_eq!(streams.len(), 1, "one video stream");
    assert_eq!(streams[0]["codec_name"], "h264");
    assert_eq!(
        (streams[0]["width"].as_u64(), streams[0]["height"].as_u64()),
        (Some(320), Some(180))
    );
    // Stripped: the source's creation time is not kept.
    assert!(
        probed["format"]["tags"].get("creation_time").is_none(),
        "{probed}"
    );
    let bytes = server
        .download(tone_mapped["id"].as_str().expect("an id"))
        .await;
    let file = data.path().join("tone-mapped.mp4");
    std::fs::write(&file, &bytes).expect("written");
    let probed = clips::probe(&file);
    let streams = clips::streams(&probed, "video");
    assert_eq!(streams.len(), 1, "one video stream");
    assert_eq!(streams[0]["pix_fmt"], "yuv420p");
    assert_eq!(streams[0]["color_transfer"], "bt709");
    println!("HDR video tone-mapped");
    let failed = server.jobs(&transcoder, "FAILED").await;
    assert_eq!(failed.len(), 1, "one failed job: {failed:?}");
    assert_eq!(refused["reason"], "unsupported_input");
    assert_eq!(refused["detail"], "not an MP4 or MOV file (matroska,webm)");
    assert!(made_of(&server, &mkv).await.is_empty());
    assert_eq!(server.press(&root, &transcoder).await, 0);
    let counted = server.missing(&root).await;
    assert_eq!(counted["unsupported"], 1, "{counted}");

    // A text file named `.jpg`: the job is failed with `fail`, on the real
    // wire, and the server keeps it FAILED with the app's reason.
    let words = pictures.file("notes.jpg", b"Only words, no picture.\n");
    let notes = server
        .upload(&root, "notes.jpg", "image/jpeg", &words)
        .await;
    assert_eq!(server.press(&root, &transcoder).await, 1);
    let deadline = Instant::now() + Duration::from_secs(30);
    let failed = loop {
        let found = server
            .jobs(&transcoder, "FAILED")
            .await
            .into_iter()
            .find(|j| j["asset"]["id"] == notes.as_str());
        if let Some(found) = found {
            break found;
        }
        assert!(Instant::now() < deadline, "no FAILED job within 30 seconds");
        tokio::time::sleep(Duration::from_millis(500)).await;
    };
    println!("failed on the server");
    assert_eq!(failed["reason"], "unsupported_input");
    assert_eq!(failed["detail"], "not an image the app can read");
    let recent = engine.status().borrow().recent.clone();
    assert_eq!(recent[0].result, "failed");
    assert_eq!(recent[0].reason.as_deref(), Some("unsupported_input"));
    assert!(made_of(&server, &notes).await.is_empty());

    // A job cancelled by a person while the app has it: the app drops it,
    // says so, and no variant appears. A large noise picture under a size it
    // never fits keeps the encode running.
    let slow_root = server.root("Transcoder e2e slow", &location).await;
    let big = pictures.photo(6000, 4000);
    let big_asset = server
        .upload(&slow_root, "big.jpg", "image/jpeg", &big)
        .await;
    let slow = server
        .recipe(json!({
            "name": "SLOW", "kind": "IMAGE", "private": false,
            "locationId": location,
            "settings": { "maxWidth": 6000, "maxHeight": 4000, "maxBytes": 10_000, "format": "AVIF" },
        }))
        .await;
    server.attach(&slow_root, &slow).await;
    assert_eq!(server.press(&slow_root, &transcoder).await, 1);
    let mut status = engine.status();
    let in_hand = tokio::time::timeout(
        Duration::from_secs(60),
        status.wait_for(|s| s.job.as_ref().is_some_and(|j| j.stage == Stage::Encoding)),
    )
    .await
    .expect("the slow job encoding within 60 seconds")
    .expect("the engine's status")
    .job
    .clone()
    .expect("a job in hand");
    println!("encoding");
    server.cancel_job(&in_hand.id.to_string()).await;
    let ended = tokio::time::timeout(
        Duration::from_secs(10),
        status.wait_for(|s| s.job.is_none()),
    )
    .await
    .expect("the job dropped within 10 seconds")
    .expect("the engine's status")
    .clone();
    println!("cancelled");
    assert_eq!(ended.recent[0].file, "big.jpg");
    assert_eq!(ended.recent[0].result, "cancelled");
    // Two check-ins later, still nothing was made of it.
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(made_of(&server, &big_asset).await.is_empty());
    assert!(
        !server
            .jobs(&transcoder, "RUNNING")
            .await
            .iter()
            .any(|j| j["id"] == in_hand.id.to_string().as_str()),
        "the cancelled job still runs on the server"
    );

    engine.stop().await;

    // An app below the server's minimum, on the same key in a data folder of
    // its own: its check-in is answered `update_required`, the work stops,
    // and the server lists it with its version and as needing an update.
    let old_data = tempfile::tempdir().expect("a data directory");
    let old = Engine::start(
        Config {
            credentials,
            app_version: "0.1.3".to_owned(),
            data_dir: old_data.path().to_owned(),
            scratch_dir: old_data.path().to_owned(),
            tools: tools.clone(),
            check_in_every: Duration::from_millis(500),
            tools_present: ToolsPresent::always(),
        },
        Arc::new(PlentyOfSpace),
    )
    .expect("the old engine to start");
    let mut status = old.status();
    tokio::time::timeout(
        Duration::from_secs(15),
        status.wait_for(|s| s.connection == Connection::UpdateRequired),
    )
    .await
    .expect("update_required within 15 seconds")
    .expect("the engine's status");
    println!("update required");
    let listed = server
        .transcoders()
        .await
        .into_iter()
        .find(|t| t["id"] == transcoder.as_str())
        .expect("the transcoder listed");
    assert_eq!(listed["appVersion"], "0.1.3");
    assert_eq!(listed["updateRequired"], true, "{listed}");
    old.stop().await;
    println!("done");
}
