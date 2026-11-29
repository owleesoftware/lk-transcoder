//! The engine against the real server: `scripts/e2e.sh` starts the server and
//! runs this test, which is ignored so that `cargo test` alone never needs it.
//! It prints progress words only: the log, the keys and the tokens stay out.

#[path = "support/server.rs"]
mod server;
mod support;

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use engine::api::{ApiError, pair};
use engine::code::parse_code;
use engine::engine::{Config, Engine};
use engine::host::Host;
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

#[tokio::test]
#[ignore = "needs the real server: run scripts/e2e.sh"]
async fn pairs_and_makes_an_image_variant() {
    let pictures = support::Pictures::new();
    let tools = Tools::from_env();
    let server = Server::sign_in(Setup::from_env(), EMAIL).await;
    println!("signed in");

    let location = server.location("Transcoder e2e", PREFIX).await;
    let root = server.root("Transcoder e2e", &location).await;
    let photo = pictures.photo(1600, 1200);
    let asset = server.upload(&root, "p.jpg", "image/jpeg", &photo).await;
    let recipe = server
        .recipe(json!({
            "name": "web", "kind": "IMAGE", "private": false,
            "locationId": location, "suffix": "-web",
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
            credentials,
            app_version: engine::VERSION.to_owned(),
            data_dir: data.path().to_owned(),
            tools: tools.clone(),
            check_in_every: Duration::from_millis(500),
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
            .find(|v| v["name"] == "p-web.webp");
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

    engine.stop().await;
    println!("done");
}
