//! The toolbox: the pins of `tools.lock.json`, their download, check and
//! unpacking, where each tool is taken from, and the probe that says the
//! tools work. Nothing reaches the network but the ignored test of the real
//! pins: the archives are small zips made here, served by `wiremock` or by a
//! listener of the test's own that stops sending part-way.

mod support;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use engine::download::Pacing;
use engine::host::Host;
use engine::settings::{self, Settings};
use engine::toolbox::{self, FetchError, Missing, Own, Pin};
use engine::tools::Tools;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_util::sync::CancellationToken;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const VERSION: &str = "0.0.0-test";

struct FakeHost {
    free: u64,
}

impl Host for FakeHost {
    fn free_space(&self, _dir: &Path) -> std::io::Result<u64> {
        Ok(self.free)
    }
    fn keep_awake(&self, _on: bool) {}
}

fn roomy() -> FakeHost {
    FakeHost { free: u64::MAX }
}

/// The waits shortened: a try after 5 milliseconds. The idle limit, which
/// also bounds the wait for an answer's headers, stays at 30 seconds, so
/// that a loaded machine never turns a slow answer into another try: the
/// tests count the requests.
fn pacing() -> Pacing {
    Pacing {
        retry_unit: Duration::from_millis(5),
        idle_limit: Duration::from_secs(30),
    }
}

/// `pacing`, with 300 milliseconds without a byte ending a try: only for
/// the tests whose point is a server that stalls.
fn stalls() -> Pacing {
    Pacing {
        idle_limit: Duration::from_millis(300),
        ..pacing()
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn sha256(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

/// A zip archive of `files` (name, contents): the entries at an even place
/// deflated, the others stored, as the two methods the real archives use.
fn zip(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    for (i, (name, data)) in files.iter().enumerate() {
        let (method, packed): (u16, Vec<u8>) = if i % 2 == 0 {
            let mut encoder =
                flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
            encoder.write_all(data).unwrap();
            (8, encoder.finish().unwrap())
        } else {
            (0, data.to_vec())
        };
        let crc = crc32fast::hash(data);
        let offset = out.len() as u32;
        let name = name.as_bytes();
        out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes()); // version needed
        out.extend_from_slice(&0u16.to_le_bytes()); // flags
        out.extend_from_slice(&method.to_le_bytes());
        out.extend_from_slice(&[0; 4]); // time and date
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&(packed.len() as u32).to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(name.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // extra
        out.extend_from_slice(name);
        out.extend_from_slice(&packed);

        central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes()); // made by
        central.extend_from_slice(&20u16.to_le_bytes()); // needed
        central.extend_from_slice(&0u16.to_le_bytes()); // flags
        central.extend_from_slice(&method.to_le_bytes());
        central.extend_from_slice(&[0; 4]);
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&(packed.len() as u32).to_le_bytes());
        central.extend_from_slice(&(data.len() as u32).to_le_bytes());
        central.extend_from_slice(&(name.len() as u16).to_le_bytes());
        central.extend_from_slice(&[0; 2 + 2 + 2 + 2 + 4]); // extra, comment, disk, attributes
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(name);
    }
    let at = out.len() as u32;
    out.extend_from_slice(&central);
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&[0; 4]); // disks
    out.extend_from_slice(&(files.len() as u16).to_le_bytes());
    out.extend_from_slice(&(files.len() as u16).to_le_bytes());
    out.extend_from_slice(&(central.len() as u32).to_le_bytes());
    out.extend_from_slice(&at.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // comment
    out
}

/// A pin of `archive` at `url`; its `unpacked` is 0, which the tests that
/// count space set.
fn pin(name: &'static str, url: String, archive: &[u8], files: &[(&str, &str)]) -> Pin {
    Pin {
        name,
        version: "1.0".into(),
        url,
        sha256: sha256(archive),
        size: archive.len() as u64,
        unpacked: 0,
        licence: "A licence".into(),
        files: files
            .iter()
            .map(|(from, to)| ((*from).to_owned(), (*to).to_owned()))
            .collect(),
    }
}

/// A library of 300 kB that does not compress to nothing, so that it comes in
/// several reads and several writes.
fn library() -> Vec<u8> {
    (0..300_000u32)
        .map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8)
        .collect()
}

fn ffmpeg_zip() -> Vec<u8> {
    zip(&[
        ("ffmpeg-1.0/bin/ffmpeg.exe", b"ffmpeg"),
        ("ffmpeg-1.0/bin/ffprobe.exe", b"ffprobe"),
        ("ffmpeg-1.0/bin/ffplay.exe", b"ffplay"),
        ("ffmpeg-1.0/LICENSE", b"GPL"),
    ])
}

fn ffmpeg_files() -> [(&'static str, &'static str); 3] {
    [
        ("ffmpeg-1.0/bin/ffmpeg.exe", "ffmpeg/ffmpeg.exe"),
        ("ffmpeg-1.0/bin/ffprobe.exe", "ffmpeg/ffprobe.exe"),
        ("ffmpeg-1.0/LICENSE", "licences/ffmpeg/LICENSE"),
    ]
}

fn vips_zip() -> Vec<u8> {
    zip(&[
        ("vips-dev/bin/vips.exe", b"vips"),
        ("vips-dev/bin/libvips-42.dll", &library()),
        ("vips-dev/bin/vipsheader.exe", b"vipsheader"),
        ("vips-dev/include/vips.h", b"header"),
        ("vips-dev/LICENSE", b"LGPL"),
    ])
}

/// A server of the two archives, a data folder, and pins naming them.
struct World {
    server: MockServer,
    data: tempfile::TempDir,
    pins: Vec<Pin>,
}

impl World {
    fn data(&self) -> &Path {
        self.data.path()
    }

    fn tools_dir(&self) -> PathBuf {
        self.data().join("tools")
    }

    async fn paths_asked(&self) -> Vec<String> {
        self.server
            .received_requests()
            .await
            .unwrap_or_default()
            .iter()
            .map(|r| r.url.path().to_owned())
            .collect()
    }

    async fn fetch(&self, own: &Own, host: &dyn Host) -> Result<(), FetchError> {
        self.fetch_fresh(own, false, host).await
    }

    async fn fetch_fresh(&self, own: &Own, fresh: bool, host: &dyn Host) -> Result<(), FetchError> {
        toolbox::fetch_from(
            &self.pins,
            self.data(),
            own,
            fresh,
            host,
            VERSION,
            &|_, _| {},
            &CancellationToken::new(),
            &pacing(),
        )
        .await
    }
}

async fn world() -> World {
    let server = MockServer::start().await;
    let (ffmpeg, vips) = (ffmpeg_zip(), vips_zip());
    for (route, body) in [("/ffmpeg.zip", &ffmpeg), ("/vips.zip", &vips)] {
        Mock::given(method("GET"))
            .and(path(route))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(body.clone()))
            .mount(&server)
            .await;
    }
    // The bytes of the files each pin names: ffmpeg, ffprobe and GPL; vips,
    // the library, vipsheader and LGPL.
    let pins = vec![
        Pin {
            unpacked: 6 + 7 + 3,
            ..pin(
                "ffmpeg",
                format!("{}/ffmpeg.zip", server.uri()),
                &ffmpeg,
                &ffmpeg_files(),
            )
        },
        Pin {
            unpacked: 4 + 300_000 + 10 + 4,
            ..pin(
                "libvips",
                format!("{}/vips.zip", server.uri()),
                &vips,
                &[
                    ("vips-dev/bin/", "vips/bin/"),
                    ("vips-dev/LICENSE", "licences/libvips/LICENSE"),
                ],
            )
        },
    ];
    World {
        server,
        data: tempfile::tempdir().unwrap(),
        pins,
    }
}

/// Every file under `dir`, as paths relative to it with `/`, sorted.
fn tree(dir: &Path) -> Vec<String> {
    fn walk(root: &Path, dir: &Path, out: &mut Vec<String>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(root, &path, out);
            } else {
                let relative = path.strip_prefix(root).unwrap();
                out.push(relative.to_string_lossy().replace('\\', "/"));
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out);
    out.sort();
    out
}

#[test]
fn the_lock_is_read_at_compile_time() {
    let pins = toolbox::pins();
    let names: Vec<&str> = pins.iter().map(|p| p.name).collect();
    assert_eq!(names, ["ffmpeg", "libvips"]);
    for pin in &pins {
        assert!(pin.url.starts_with("https://"), "{}", pin.url);
        assert_eq!(pin.sha256.len(), 64, "{}", pin.name);
        assert!(
            pin.sha256
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        );
        assert!(pin.size > 0, "{}", pin.name);
        assert!(pin.unpacked > 0, "{}", pin.name);
        assert!(!pin.licence.is_empty(), "{}", pin.name);
        assert!(!pin.version.is_empty(), "{}", pin.name);
        assert!(!pin.files.is_empty(), "{}", pin.name);
    }
    let id = toolbox::lock_id();
    assert_eq!(id.len(), 12);
    assert!(
        id.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    );
    // The hash of the file as it is kept, which the build script reads too.
    let kept =
        std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tools.lock.json")).unwrap();
    assert_eq!(id, sha256(&kept)[..12]);
}

#[tokio::test]
async fn a_download_is_checked_and_unpacked() {
    let w = world().await;
    let seen = Mutex::new(Vec::new());
    let fetched = toolbox::fetch_from(
        &w.pins,
        w.data(),
        &Own::default(),
        false,
        &roomy(),
        VERSION,
        &|so_far, all| seen.lock().unwrap().push((so_far, all)),
        &CancellationToken::new(),
        &pacing(),
    )
    .await;
    assert_eq!(fetched, Ok(()));

    let id = toolbox::lock_id();
    let expected: Vec<String> = [
        "ffmpeg/ffmpeg.exe",
        "ffmpeg/ffprobe.exe",
        "licences/ffmpeg/LICENSE",
        "licences/libvips/LICENSE",
        "ready.json",
        "vips/bin/libvips-42.dll",
        "vips/bin/vips.exe",
        "vips/bin/vipsheader.exe",
    ]
    .iter()
    .map(|file| format!("{id}/{file}"))
    .collect();
    assert_eq!(tree(&w.tools_dir()), expected);
    let home = w.tools_dir().join(&id);
    assert_eq!(
        std::fs::read(home.join("ffmpeg/ffmpeg.exe")).unwrap(),
        b"ffmpeg"
    );
    assert_eq!(
        std::fs::read(home.join("vips/bin/libvips-42.dll")).unwrap(),
        library()
    );
    assert_eq!(
        std::fs::read(home.join("licences/libvips/LICENSE")).unwrap(),
        b"LGPL"
    );

    // `ready.json` lists every file unpacked, with its size.
    let ready: Value = serde_json::from_slice(&std::fs::read(home.join("ready.json")).unwrap())
        .expect("ready.json is JSON");
    let listed: Vec<(String, u64)> = ready["archives"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|a| a["files"].as_array().unwrap().clone())
        .map(|f| {
            (
                f["path"].as_str().unwrap().to_owned(),
                f["size"].as_u64().unwrap(),
            )
        })
        .collect();
    assert!(
        listed.contains(&("ffmpeg/ffmpeg.exe".into(), 6)),
        "{listed:?}"
    );
    assert!(
        listed.contains(&("vips/bin/libvips-42.dll".into(), 300_000)),
        "{listed:?}"
    );
    assert_eq!(listed.len(), 7);

    // The progress reached the whole, which is both archives.
    let all: u64 = w.pins.iter().map(|p| p.size).sum();
    let seen = seen.into_inner().unwrap();
    assert_eq!(seen.last(), Some(&(all, all)));
    assert!(
        seen.iter()
            .all(|&(so_far, total)| total == all && so_far <= all)
    );

    // Each request says only the app and its version.
    for request in w.server.received_requests().await.unwrap() {
        assert_eq!(
            request.headers.get("user-agent").unwrap(),
            "lk-transcoder/0.0.0-test"
        );
        assert!(request.headers.get("authorization").is_none());
        assert!(request.headers.get("cookie").is_none());
    }

    // Found where `locate` says, and every file there.
    let tools = toolbox::locate(w.data(), &Own::default());
    assert_eq!(tools, Tools::in_dir(&home));
    assert_eq!(toolbox::present(&tools), Ok(()));

    // Everything ready: no request at all.
    assert_eq!(w.paths_asked().await, ["/ffmpeg.zip", "/vips.zip"]);
    assert_eq!(w.fetch(&Own::default(), &roomy()).await, Ok(()));
    assert_eq!(w.paths_asked().await, ["/ffmpeg.zip", "/vips.zip"]);
}

#[tokio::test]
async fn a_wrong_archive_is_never_unpacked() {
    let right = ffmpeg_zip();
    let mut changed = right.clone();
    changed[40] ^= 1;
    let truncated = right[..right.len() / 2].to_vec();
    let page = b"<!doctype html><html><body>Not here</body></html>".to_vec();
    for (case, body, content_type) in [
        ("one byte changed", changed, "application/zip"),
        ("truncated", truncated, "application/zip"),
        ("an HTML page", page, "text/html"),
    ] {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/ffmpeg.zip"))
            .respond_with(ResponseTemplate::new(200).set_body_raw(body, content_type))
            .mount(&server)
            .await;
        let pins = [pin(
            "ffmpeg",
            format!("{}/ffmpeg.zip", server.uri()),
            &right,
            &ffmpeg_files(),
        )];
        let data = tempfile::tempdir().unwrap();
        let fetched = toolbox::fetch_from(
            &pins,
            data.path(),
            &Own::default(),
            false,
            &roomy(),
            VERSION,
            &|_, _| {},
            &CancellationToken::new(),
            &pacing(),
        )
        .await;
        assert_eq!(fetched, Err(FetchError::NotTheFile), "{case}");
        let asked = server.received_requests().await.unwrap().len();
        assert_eq!(asked, 3, "{case}: three tries");
        // No folder, no part file: nothing at all.
        assert_eq!(tree(data.path()), Vec::<String>::new(), "{case}");
    }
}

#[tokio::test]
async fn unpacking_stays_in_its_folder() {
    // Each an entry of the archive and the pin that maps it: a path that
    // leaves, an absolute one, a name Windows reserves, one with a colon and
    // a pin whose own target leaves, each named by the pin (refused before
    // any request); then the same in a folder the pin takes whole (refused
    // by the archive's reading, once it has come).
    let cases: [(&str, &str, &str); 11] = [
        ("../x", "../x", "x"),
        ("/abs/x", "/abs/x", "x"),
        ("CON", "CON", "con.txt"),
        ("a/b:c", "a/b:c", "x"),
        ("a/x", "a/x", "../x"),
        ("a/../../x", "a/", "out/"),
        ("a/CON", "a/", "out/"),
        ("a/nul.txt", "a/", "out/"),
        ("a/b:c", "a/", "out/"),
        ("a/CONIN$", "a/", "out/"),
        ("a/clock$.txt", "a/", "out/"),
    ];
    for (entry, from, to) in cases {
        let archive = zip(&[("a/fine", b"fine"), (entry, b"evil")]);
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/ffmpeg.zip"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(archive.clone()))
            .mount(&server)
            .await;
        let pins = [pin(
            "ffmpeg",
            format!("{}/ffmpeg.zip", server.uri()),
            &archive,
            &[("a/fine", "fine"), (from, to)],
        )];
        let parent = tempfile::tempdir().unwrap();
        let data = parent.path().join("data");
        std::fs::create_dir(&data).unwrap();
        let fetched = toolbox::fetch_from(
            &pins,
            &data,
            &Own::default(),
            false,
            &roomy(),
            VERSION,
            &|_, _| {},
            &CancellationToken::new(),
            &pacing(),
        )
        .await;
        assert!(
            matches!(fetched, Err(FetchError::Unpack(_))),
            "{entry}: {fetched:?}"
        );
        assert_eq!(tree(parent.path()), Vec::<String>::new(), "{entry}");
        assert!(!Path::new("/abs/x").exists());
    }
}

/// A listener that answers each request with a 200 for `body`, sends the
/// first `sent` bytes of it (in two pieces) and then nothing more, keeping the connection
/// open. The address of `/ffmpeg.zip` on it, and the count of requests.
async fn stalling(body: Vec<u8>, sent: usize) -> (String, Arc<AtomicUsize>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}/ffmpeg.zip", listener.local_addr().unwrap());
    let asked = Arc::new(AtomicUsize::new(0));
    let count = asked.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            count.fetch_add(1, Ordering::SeqCst);
            let body = body.clone();
            tokio::spawn(async move {
                let mut request = Vec::new();
                let mut buffer = [0u8; 1024];
                while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                    match socket.read(&mut buffer).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => request.extend_from_slice(&buffer[..n]),
                    }
                }
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/zip\r\nContent-Length: {}\r\n\r\n",
                    body.len()
                );
                let _ = socket.write_all(head.as_bytes()).await;
                // In two pieces, so that each try shows more than one step.
                let _ = socket.write_all(&body[..sent / 2]).await;
                let _ = socket.flush().await;
                tokio::time::sleep(Duration::from_millis(50)).await;
                let _ = socket.write_all(&body[sent / 2..sent]).await;
                let _ = socket.flush().await;
                tokio::time::sleep(Duration::from_secs(3600)).await;
            });
        }
    });
    (address, asked)
}

#[tokio::test]
async fn one_file_is_never_written_twice() {
    // The same entry twice, and two names that differ only in case, which a
    // disk of Windows or of a Mac takes for one file.
    for entries in [
        [("a/x", &b"one"[..]), ("a/x", &b"two"[..])],
        [("a/X", &b"one"[..]), ("a/x", &b"two"[..])],
    ] {
        let archive = zip(&entries);
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/ffmpeg.zip"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(archive.clone()))
            .mount(&server)
            .await;
        let pins = [pin(
            "ffmpeg",
            format!("{}/ffmpeg.zip", server.uri()),
            &archive,
            &[("a/", "out/")],
        )];
        let data = tempfile::tempdir().unwrap();
        let fetched = toolbox::fetch_from(
            &pins,
            data.path(),
            &Own::default(),
            false,
            &roomy(),
            VERSION,
            &|_, _| {},
            &CancellationToken::new(),
            &pacing(),
        )
        .await;
        assert!(
            matches!(&fetched, Err(FetchError::Unpack(why)) if why.contains("twice")),
            "{entries:?}: {fetched:?}"
        );
        assert_eq!(tree(data.path()), Vec::<String>::new());
    }
}

#[tokio::test]
async fn plain_http_only_for_a_loopback_pin() {
    let archive = ffmpeg_zip();
    let fetch = |pins: Vec<Pin>| async move {
        let data = tempfile::tempdir().unwrap();
        toolbox::fetch_from(
            &pins,
            data.path(),
            &Own::default(),
            false,
            &roomy(),
            VERSION,
            &|_, _| {},
            &CancellationToken::new(),
            &pacing(),
        )
        .await
    };
    let target = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/ffmpeg.zip"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(archive.clone()))
        .mount(&target)
        .await;
    let port = target.address().port();

    // A pin of plain http to the name `localhost` is refused before any request.
    let named = pin(
        "ffmpeg",
        format!("http://localhost:{port}/ffmpeg.zip"),
        &archive,
        &ffmpeg_files(),
    );
    assert!(
        matches!(fetch(vec![named]).await, Err(FetchError::Unreachable(_))),
        "localhost"
    );
    assert_eq!(target.received_requests().await.unwrap().len(), 0);

    // A loopback pin sent on to another loopback port is followed.
    let start = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/ffmpeg.zip"))
        .respond_with(
            ResponseTemplate::new(302)
                .insert_header("location", format!("http://127.0.0.1:{port}/ffmpeg.zip")),
        )
        .mount(&start)
        .await;
    let sent_on = pin(
        "ffmpeg",
        format!("{}/ffmpeg.zip", start.uri()),
        &archive,
        &ffmpeg_files(),
    );
    assert_eq!(fetch(vec![sent_on]).await, Ok(()));
    assert_eq!(target.received_requests().await.unwrap().len(), 1);

    // Sent on to the name `localhost`: not followed, and each try fails.
    let elsewhere = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/ffmpeg.zip"))
        .respond_with(
            ResponseTemplate::new(302)
                .insert_header("location", format!("http://localhost:{port}/ffmpeg.zip")),
        )
        .mount(&elsewhere)
        .await;
    let sent_to_a_name = pin(
        "ffmpeg",
        format!("{}/ffmpeg.zip", elsewhere.uri()),
        &archive,
        &ffmpeg_files(),
    );
    assert!(matches!(
        fetch(vec![sent_to_a_name]).await,
        Err(FetchError::Unreachable(_))
    ));
    assert_eq!(elsewhere.received_requests().await.unwrap().len(), 3);
    assert_eq!(target.received_requests().await.unwrap().len(), 1);
}

#[tokio::test]
async fn a_cancelled_download_leaves_nothing() {
    let archive = ffmpeg_zip();

    // A cancel once bytes have come.
    let (address, asked) = stalling(archive.clone(), archive.len() / 2).await;
    let pins = [pin("ffmpeg", address, &archive, &ffmpeg_files())];
    let data = tempfile::tempdir().unwrap();
    let cancel = CancellationToken::new();
    let fetched = toolbox::fetch_from(
        &pins,
        data.path(),
        &Own::default(),
        false,
        &roomy(),
        VERSION,
        &|so_far, _| {
            if so_far > 0 {
                cancel.cancel();
            }
        },
        &cancel,
        &pacing(),
    )
    .await;
    assert_eq!(fetched, Err(FetchError::Cancelled));
    assert_eq!(
        asked.load(Ordering::SeqCst),
        1,
        "a cancel is not tried again"
    );
    assert_eq!(tree(data.path()), Vec::<String>::new());

    // A server that goes quiet part-way: given up after the idle limit,
    // three times; the progress shown never goes back on a new try.
    let (address, asked) = stalling(archive.clone(), archive.len() / 2).await;
    let pins = [pin("ffmpeg", address, &archive, &ffmpeg_files())];
    let data = tempfile::tempdir().unwrap();
    let seen = Mutex::new(Vec::new());
    let fetched = toolbox::fetch_from(
        &pins,
        data.path(),
        &Own::default(),
        false,
        &roomy(),
        VERSION,
        &|so_far, _| seen.lock().unwrap().push(so_far),
        &CancellationToken::new(),
        &stalls(),
    )
    .await;
    assert!(
        matches!(fetched, Err(FetchError::Unreachable(_))),
        "{fetched:?}"
    );
    assert_eq!(asked.load(Ordering::SeqCst), 3);
    assert_eq!(tree(data.path()), Vec::<String>::new());
    let seen = seen.into_inner().unwrap();
    assert!(!seen.is_empty());
    assert!(seen.windows(2).all(|w| w[0] <= w[1]), "{seen:?}");
}

#[tokio::test]
async fn no_space_before_any_request() {
    let w = world().await;
    // Each archive twice (it, and room to spare while it is read) and the
    // files it unpacks to.
    let needs: u64 = w.pins.iter().map(|p| 2 * p.size + p.unpacked).sum();
    let short = FakeHost { free: needs - 1 };
    assert_eq!(
        w.fetch(&Own::default(), &short).await,
        Err(FetchError::NoSpace {
            needs,
            has: needs - 1
        })
    );
    assert_eq!(w.paths_asked().await, Vec::<String>::new());
    // Exactly that much is enough.
    assert_eq!(
        w.fetch(&Own::default(), &FakeHost { free: needs }).await,
        Ok(())
    );
}

#[tokio::test]
async fn a_tool_that_does_not_work_is_not_ready() {
    // Before the first process is started.
    let _encodes = support::heavy().await;
    let cancel = CancellationToken::new();

    // A file missing: named, and nothing is run.
    let data = tempfile::tempdir().unwrap();
    let tools = toolbox::locate(data.path(), &Own::default());
    assert_eq!(
        toolbox::present(&tools),
        Err(Missing::File(tools.ffmpeg.clone()))
    );
    assert_eq!(
        toolbox::probe(&tools, &cancel).await,
        Err(Missing::File(tools.ffmpeg.clone()))
    );

    // An empty file in each place: present, but it does not run.
    for program in [
        &tools.ffmpeg,
        &tools.ffprobe,
        &tools.vips,
        &tools.vipsheader,
    ] {
        std::fs::create_dir_all(program.parent().unwrap()).unwrap();
        std::fs::write(program, b"").unwrap();
    }
    assert_eq!(toolbox::present(&tools), Ok(()));
    match toolbox::probe(&tools, &cancel).await {
        Err(Missing::DoesNotRun { tool, detail }) => {
            assert_eq!(tool, "ffmpeg");
            assert!(detail.starts_with("cannot run ffmpeg: "), "{detail}");
        }
        other => panic!("{other:?}"),
    }

    // A tool that fails naming a file of the data folder: the detail names
    // the folder only as `<data folder>`.
    let folder = data.path().to_string_lossy().into_owned();
    let said = format!("{folder}{}x.dll was not found\n", std::path::MAIN_SEPARATOR);
    support::stand_in_at(&tools.ffmpeg, "", &said, 1);
    match toolbox::probe(&tools, &cancel).await {
        Err(Missing::DoesNotRun { tool, detail }) => {
            assert_eq!(tool, "ffmpeg");
            assert!(!detail.contains(&folder), "{detail}");
            assert!(detail.starts_with("<data folder>"), "{detail}");
            assert!(detail.ends_with("x.dll was not found"), "{detail}");
        }
        other => panic!("{other:?}"),
    }

    // The tools of the tests' environment work.
    let real = support::tools();
    assert_eq!(toolbox::probe(&real, &cancel).await, Ok(()));

    // An FFmpeg whose encoders lack x265.
    let dir = tempfile::tempdir().unwrap();
    let says = " V....D libx264              libx264 H.264 / AVC / MPEG-4 AVC (codec h264)\n \
                V....D libvpx               libvpx VP8 (codec vp8)\n";
    let tools = Tools {
        ffmpeg: support::stand_in(dir.path(), "ffmpeg", says),
        ..real
    };
    assert_eq!(
        toolbox::probe(&tools, &cancel).await,
        Err(Missing::Encoder("libx265".into()))
    );
}

/// The two lines the pinned build's `ffmpeg -hide_banner -filters` has for
/// the filters of a tone map.
const TONEMAP_LINE: &str =
    " .S tonemap           V->V       Conversion to/from different dynamic ranges.\n";
const ZSCALE_LINE: &str =
    " .S zscale            V->V       Apply resizing, colorspace and bit depth conversion.\n";

#[tokio::test]
async fn missing_filter_reads_the_listing() {
    let cancel = CancellationToken::new();
    let dir = tempfile::tempdir().unwrap();
    let with = |ffmpeg: PathBuf| Tools {
        ffmpeg,
        ..support::tools()
    };
    let both = with(support::stand_in(
        dir.path(),
        "both",
        &format!("{TONEMAP_LINE}{ZSCALE_LINE}"),
    ));
    assert_eq!(toolbox::missing_filter(&both, &cancel).await, None);
    let one = with(support::stand_in(dir.path(), "one", TONEMAP_LINE));
    assert_eq!(
        toolbox::missing_filter(&one, &cancel).await,
        Some("zscale".to_owned())
    );
    let failing = dir
        .path()
        .join(format!("failing{}", std::env::consts::EXE_SUFFIX));
    support::stand_in_at(
        &failing,
        &format!("{TONEMAP_LINE}{ZSCALE_LINE}"),
        "it failed",
        1,
    );
    assert_eq!(
        toolbox::missing_filter(&with(failing), &cancel).await,
        Some("zscale".to_owned())
    );
}

#[tokio::test]
async fn a_missing_filter_does_not_close_the_gate() {
    let cancel = CancellationToken::new();
    let dir = tempfile::tempdir().unwrap();
    let says = " V....D libx264              libx264 H.264 / AVC / MPEG-4 AVC (codec h264)\n \
                V....D libx265              libx265 H.265 / HEVC (codec hevc)\n";
    let tools = Tools {
        ffmpeg: support::stand_in(dir.path(), "ffmpeg", says),
        ..support::tools()
    };
    assert_eq!(
        toolbox::missing_filter(&tools, &cancel).await,
        Some("zscale".to_owned())
    );
    assert_eq!(toolbox::probe(&tools, &cancel).await, Ok(()));
}

#[tokio::test]
async fn a_folder_of_ones_own_is_used() {
    let w = world().await;
    let mine = tempfile::tempdir().unwrap();
    let home = w.tools_dir().join(toolbox::lock_id());

    let own = Own {
        ffmpeg_dir: Some(mine.path().to_path_buf()),
        vips_dir: None,
    };
    assert_eq!(
        toolbox::locate(w.data(), &own),
        Tools {
            ffmpeg: mine.path().join("ffmpeg.exe"),
            ffprobe: mine.path().join("ffprobe.exe"),
            ..Tools::in_dir(&home)
        }
    );
    let theirs = Own {
        ffmpeg_dir: None,
        vips_dir: Some(mine.path().to_path_buf()),
    };
    assert_eq!(
        toolbox::locate(w.data(), &theirs),
        Tools {
            vips: mine.path().join("vips.exe"),
            vipsheader: mine.path().join("vipsheader.exe"),
            ..Tools::in_dir(&home)
        }
    );

    // Only libvips is downloaded.
    assert_eq!(w.fetch(&own, &roomy()).await, Ok(()));
    assert_eq!(w.paths_asked().await, ["/vips.zip"]);
    let files = tree(&home);
    assert!(files.iter().all(|f| !f.contains("ffmpeg")), "{files:?}");
    assert!(files.contains(&"vips/bin/vips.exe".to_owned()), "{files:?}");
}

#[tokio::test]
async fn earlier_copies_are_removed_once_ready() {
    let w = world().await;
    let earlier = w.tools_dir().join("0123456789ab");
    std::fs::create_dir_all(earlier.join("ffmpeg")).unwrap();
    std::fs::write(earlier.join("ffmpeg/ffmpeg.exe"), b"old").unwrap();

    // A fetch that fails leaves the earlier copy.
    let mut wrong = w.pins.clone();
    wrong[1].sha256 = "0".repeat(64);
    let failed = toolbox::fetch_from(
        &wrong,
        w.data(),
        &Own::default(),
        false,
        &roomy(),
        VERSION,
        &|_, _| {},
        &CancellationToken::new(),
        &pacing(),
    )
    .await;
    assert_eq!(failed, Err(FetchError::NotTheFile));
    assert_eq!(tree(&w.tools_dir()), ["0123456789ab/ffmpeg/ffmpeg.exe"]);

    // One that succeeds removes it.
    assert_eq!(w.fetch(&Own::default(), &roomy()).await, Ok(()));
    let left: Vec<String> = std::fs::read_dir(w.tools_dir())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(left, [toolbox::lock_id()]);
}

#[tokio::test]
#[ignore = "downloads the pinned FFmpeg and libvips (about 131 MB) and runs them; the Windows check runs it"]
async fn fetches_the_pinned_tools_for_real() {
    let data = tempfile::tempdir().unwrap();
    let seen = Mutex::new((0, 0));
    let cancel = CancellationToken::new();
    let fetched = toolbox::fetch(
        data.path(),
        &Own::default(),
        false,
        &roomy(),
        engine::VERSION,
        &|so_far, all| *seen.lock().unwrap() = (so_far, all),
        &cancel,
    )
    .await;
    assert_eq!(fetched, Ok(()));
    let all: u64 = toolbox::pins().iter().map(|p| p.size).sum();
    assert_eq!(*seen.lock().unwrap(), (all, all));
    let tools = toolbox::locate(data.path(), &Own::default());
    assert_eq!(toolbox::present(&tools), Ok(()));
    assert_eq!(toolbox::probe(&tools, &cancel).await, Ok(()));
}

#[test]
fn the_folders_of_ones_own_survive() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("settings.json");
    assert_eq!(settings::load(dir.path()).ffmpeg_dir, None);
    assert_eq!(settings::load(dir.path()).vips_dir, None);

    // Kept and read back; one not set is no key.
    let mine = dir.path().join("my ffmpeg");
    let kept = Settings {
        ffmpeg_dir: Some(mine.clone()),
        ..Settings::default()
    };
    settings::save(dir.path(), &kept).expect("saved");
    assert_eq!(settings::load(dir.path()), kept);
    let written: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    assert_eq!(
        written,
        json!({ "forceSoftware": false, "ffmpegDir": mine.to_str().unwrap() })
    );
    let both = Settings {
        ffmpeg_dir: Some(mine.clone()),
        vips_dir: Some(dir.path().join("vips")),
        ..Settings::default()
    };
    settings::save(dir.path(), &both).expect("saved");
    assert_eq!(settings::load(dir.path()), both);

    // Missing, empty, or not a string: the app's own, and the rest still read.
    for text in [
        r#"{"forceSoftware": true}"#,
        r#"{"forceSoftware": true, "ffmpegDir": "", "vipsDir": ""}"#,
        r#"{"forceSoftware": true, "ffmpegDir": 5, "vipsDir": ["a"]}"#,
        r#"{"forceSoftware": true, "ffmpegDir": null, "vipsDir": {"a": 1}}"#,
        // A relative folder would depend on where the app was started.
        r#"{"forceSoftware": true, "ffmpegDir": "ffmpeg", "vipsDir": "tools/vips"}"#,
    ] {
        std::fs::write(&file, text).unwrap();
        let read = settings::load(dir.path());
        assert!(read.force_software, "{text}");
        assert_eq!(read.ffmpeg_dir, None, "{text}");
        assert_eq!(read.vips_dir, None, "{text}");
        assert_eq!(std::fs::read(&file).unwrap(), text.as_bytes());
    }
}

#[test]
fn the_scratch_folder_survives() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("settings.json");
    // Absent: the app's own data folder.
    assert_eq!(settings::load(dir.path()).scratch_dir, None);

    // Kept and read back, beside the other keys, which it leaves alone.
    let mine = dir.path().join("my scratch");
    let kept = Settings {
        force_software: true,
        ffmpeg_dir: Some(dir.path().join("ffmpeg")),
        scratch_dir: Some(mine.clone()),
        ..Settings::default()
    };
    settings::save(dir.path(), &kept).expect("saved");
    assert_eq!(settings::load(dir.path()), kept);
    let written: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    assert_eq!(
        written,
        json!({
            "forceSoftware": true,
            "ffmpegDir": dir.path().join("ffmpeg").to_str().unwrap(),
            "scratchDir": mine.to_str().unwrap(),
        })
    );
    // None again: no key.
    settings::save(dir.path(), &Settings::default()).expect("saved");
    let written: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    assert_eq!(written, json!({ "forceSoftware": false }));

    // Missing, empty, not a string or relative: the app's own, and the rest
    // still read.
    for text in [
        r#"{"forceSoftware": true, "vipsDir": "VIPS"}"#,
        r#"{"forceSoftware": true, "vipsDir": "VIPS", "scratchDir": ""}"#,
        r#"{"forceSoftware": true, "vipsDir": "VIPS", "scratchDir": 5}"#,
        r#"{"forceSoftware": true, "vipsDir": "VIPS", "scratchDir": null}"#,
        r#"{"forceSoftware": true, "vipsDir": "VIPS", "scratchDir": ["D:\\"]}"#,
        r#"{"forceSoftware": true, "vipsDir": "VIPS", "scratchDir": "scratch"}"#,
    ] {
        let vips = dir.path().join("vips");
        let text = text.replace("VIPS", &vips.to_str().unwrap().replace('\\', "\\\\"));
        std::fs::write(&file, &text).unwrap();
        let read = settings::load(dir.path());
        assert!(read.force_software, "{text}");
        assert_eq!(read.vips_dir, Some(vips), "{text}");
        assert_eq!(read.scratch_dir, None, "{text}");
        assert_eq!(std::fs::read(&file).unwrap(), text.as_bytes());
    }
}

#[tokio::test]
async fn a_fresh_fetch_replaces_a_ready_copy_that_does_not_run() {
    // Before the first process is started.
    let _encodes = support::heavy().await;
    let w = world().await;
    assert_eq!(w.fetch(&Own::default(), &roomy()).await, Ok(()));
    let tools = toolbox::locate(w.data(), &Own::default());
    // Broken, at the size `ready.json` lists: the copy still reads as ready.
    std::fs::write(&tools.ffmpeg, b"\0\0\0\0\0\0").unwrap();
    assert!(matches!(
        toolbox::probe(&tools, &CancellationToken::new()).await,
        Err(Missing::DoesNotRun { tool, .. }) if tool == "ffmpeg"
    ));
    assert_eq!(w.fetch(&Own::default(), &roomy()).await, Ok(()));
    assert_eq!(
        w.paths_asked().await,
        ["/ffmpeg.zip", "/vips.zip"],
        "nothing asked again"
    );
    assert_eq!(std::fs::read(&tools.ffmpeg).unwrap(), b"\0\0\0\0\0\0");

    // Asked for afresh: both archives again, and the copy replaced.
    assert_eq!(w.fetch_fresh(&Own::default(), true, &roomy()).await, Ok(()));
    assert_eq!(
        w.paths_asked().await,
        ["/ffmpeg.zip", "/vips.zip", "/ffmpeg.zip", "/vips.zip"]
    );
    assert_eq!(std::fs::read(&tools.ffmpeg).unwrap(), b"ffmpeg");
    let left: Vec<String> = std::fs::read_dir(w.tools_dir())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(left, [toolbox::lock_id()]);
}

#[tokio::test]
async fn a_fresh_fetch_with_nothing_to_download_is_done() {
    let w = world().await;
    let mine = tempfile::tempdir().unwrap();
    let own = Own {
        ffmpeg_dir: Some(mine.path().join("ffmpeg")),
        vips_dir: Some(mine.path().join("vips")),
    };
    // Both tools are folders of one's own: nothing is asked, fresh or not.
    assert_eq!(w.fetch_fresh(&own, true, &roomy()).await, Ok(()));
    assert_eq!(w.fetch_fresh(&own, false, &roomy()).await, Ok(()));
    assert!(w.paths_asked().await.is_empty());
}

#[tokio::test]
async fn the_earlier_copy_is_kept_when_a_rename_fails_twice() {
    let w = world().await;
    let id = toolbox::lock_id();
    let home = w.tools_dir().join(&id);
    assert_eq!(w.fetch(&Own::default(), &roomy()).await, Ok(()));
    let files = tree(&home);

    // Download again: the earlier copy is moved aside, and then neither the
    // new folder nor the earlier one can be renamed into place.
    let renames = toolbox::Renames {
        rename: Arc::new(|from: &Path, to: &Path| {
            let into_home =
                to.file_name().and_then(|n| n.to_str()) == Some(toolbox::lock_id().as_str());
            if into_home {
                Err(std::io::Error::other("held"))
            } else {
                std::fs::rename(from, to)
            }
        }),
        tries: 2,
        wait: Duration::from_millis(10),
    };
    let failed = toolbox::fetch_with(
        &w.pins,
        w.data(),
        &Own::default(),
        true,
        &roomy(),
        VERSION,
        &|_, _| {},
        &CancellationToken::new(),
        &pacing(),
        &renames,
    )
    .await;
    assert_eq!(
        failed,
        Err(FetchError::Unpack(
            "the tools cannot be put in place".into()
        ))
    );
    assert!(!home.exists());
    // The earlier copy is still on the disk, whole, beside the tools' folder
    // of this lock: the part folder went, and did not take it.
    let kept: Vec<String> = std::fs::read_dir(w.tools_dir())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(kept, [format!("{id}.earlier")]);
    assert_eq!(tree(&w.tools_dir().join(format!("{id}.earlier"))), files);

    // The next fetch puts it back and, as it is ready, asks for nothing.
    let asked = w.paths_asked().await.len();
    assert_eq!(w.fetch(&Own::default(), &roomy()).await, Ok(()));
    assert_eq!(tree(&home), files);
    assert_eq!(w.paths_asked().await.len(), asked);
    assert!(!w.tools_dir().join(format!("{id}.earlier")).exists());

    // An earlier copy beside a folder in place is stale, and is cleared.
    let stale = w.tools_dir().join(format!("{id}.earlier"));
    std::fs::create_dir_all(stale.join("ffmpeg")).unwrap();
    std::fs::write(stale.join("ffmpeg/ffmpeg.exe"), b"old").unwrap();
    assert_eq!(w.fetch(&Own::default(), &roomy()).await, Ok(()));
    assert!(!stale.exists());
    assert_eq!(tree(&home), files);
}

/// What each answer of a pin's address that is not the archive ends in: a
/// refusal by the server (a 4xx) names the pin, and a 404 or 410 is not tried
/// again; a 403 or a 429 is a limit (a host's rate limit answers either), not
/// an address that is gone, so it goes as a 5xx, a stall (above) and a
/// refused connection go: tried three times and `Unreachable`.
#[tokio::test]
async fn a_refusal_by_the_server_is_told_from_an_unreachable_one() {
    let archive = ffmpeg_zip();
    for (status, tries) in [
        (404u16, 1usize),
        (410, 1),
        (400, 3),
        (403, 3),
        (429, 3),
        (503, 3),
    ] {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/ffmpeg.zip"))
            .respond_with(ResponseTemplate::new(status))
            .mount(&server)
            .await;
        let pins = [pin(
            "ffmpeg",
            format!("{}/ffmpeg.zip", server.uri()),
            &archive,
            &ffmpeg_files(),
        )];
        let data = tempfile::tempdir().unwrap();
        let fetched = toolbox::fetch_from(
            &pins,
            data.path(),
            &Own::default(),
            false,
            &roomy(),
            VERSION,
            &|_, _| {},
            &CancellationToken::new(),
            &pacing(),
        )
        .await;
        if status < 500 && status != 403 && status != 429 {
            assert_eq!(
                fetched,
                Err(FetchError::Refused {
                    name: "ffmpeg".into(),
                    status
                }),
                "{status}"
            );
        } else {
            assert!(
                matches!(fetched, Err(FetchError::Unreachable(_))),
                "{status}: {fetched:?}"
            );
        }
        let asked = server.received_requests().await.unwrap().len();
        assert_eq!(asked, tries, "{status}");
        assert_eq!(tree(data.path()), Vec::<String>::new(), "{status}");
    }

    // A connection refused: nothing listens there any more.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}/ffmpeg.zip", listener.local_addr().unwrap());
    drop(listener);
    let pins = [pin("ffmpeg", address, &archive, &ffmpeg_files())];
    let data = tempfile::tempdir().unwrap();
    let fetched = toolbox::fetch_from(
        &pins,
        data.path(),
        &Own::default(),
        false,
        &roomy(),
        VERSION,
        &|_, _| {},
        &CancellationToken::new(),
        &pacing(),
    )
    .await;
    assert!(
        matches!(fetched, Err(FetchError::Unreachable(_))),
        "{fetched:?}"
    );
    assert_eq!(tree(data.path()), Vec::<String>::new());
}
