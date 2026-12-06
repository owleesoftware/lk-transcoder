//! The finder of drives: the marker read, the search from the roots, the
//! re-check of the paths kept, and a folder chosen in the picker.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use engine::drives::{self, ChooseError, MARKER};
use engine::settings;
use serde_json::json;
use uuid::Uuid;

const PHOTOS: Uuid = Uuid::from_u128(0x5106);
const VIDEOS: Uuid = Uuid::from_u128(0x7106);
const OTHER: Uuid = Uuid::from_u128(0x0123);

fn mark(dir: &Path, store: Uuid, proof: &str) -> PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(
        dir.join(MARKER),
        json!({"store": store, "proof": proof, "claimedAt": "2026-12-06T10:00:00Z"}).to_string(),
    )
    .unwrap();
    dir.to_owned()
}

fn wanted(ids: &[Uuid]) -> BTreeSet<Uuid> {
    ids.iter().copied().collect()
}

fn found_at(roots: &[PathBuf], ids: &[Uuid]) -> BTreeMap<Uuid, PathBuf> {
    drives::search(roots, &wanted(ids))
        .into_iter()
        .map(|(id, found)| (id, found.path))
        .collect()
}

#[test]
fn a_marker_at_the_root_is_found() {
    let root = tempfile::tempdir().unwrap();
    mark(root.path(), PHOTOS, "p");
    let found = drives::search(&[root.path().to_owned()], &wanted(&[PHOTOS]));
    assert_eq!(found[&PHOTOS].path, root.path());
    assert_eq!(found[&PHOTOS].proof, "p");
}

#[test]
fn a_marker_one_or_two_levels_down_is_found_and_three_is_not() {
    let root = tempfile::tempdir().unwrap();
    let one = mark(&root.path().join("photos"), PHOTOS, "p");
    let two = mark(&root.path().join("media").join("videos"), VIDEOS, "v");
    mark(&root.path().join("a").join("b").join("c"), OTHER, "o");
    let found = found_at(&[root.path().to_owned()], &[PHOTOS, VIDEOS, OTHER]);
    assert_eq!(found.get(&PHOTOS), Some(&one));
    assert_eq!(found.get(&VIDEOS), Some(&two));
    assert_eq!(found.get(&OTHER), None, "three levels down was searched");
}

#[test]
fn the_skipped_names_are_not_searched() {
    let root = tempfile::tempdir().unwrap();
    let skipped = [
        ".hidden",
        "$RECYCLE.BIN",
        "System Volume Information",
        "Windows",
        "Program Files",
        "Program Files (x86)",
        "ProgramData",
        "AppData",
        "node_modules",
    ];
    for (n, name) in skipped.iter().enumerate() {
        let id = Uuid::from_u128(1000 + n as u128);
        mark(&root.path().join(name), id, "x");
        // Below one too, and as the second level's name.
        mark(&root.path().join(name).join("inside"), id, "x");
        mark(&root.path().join("level").join(name), id, "x");
    }
    let ids: Vec<Uuid> = (0..skipped.len())
        .map(|n| Uuid::from_u128(1000 + n as u128))
        .collect();
    assert_eq!(found_at(&[root.path().to_owned()], &ids), BTreeMap::new());
    // Their case does not matter: Windows's names are not told apart by it.
    let other = tempfile::tempdir().unwrap();
    mark(&other.path().join("program files"), PHOTOS, "p");
    mark(&other.path().join("NODE_MODULES"), VIDEOS, "v");
    assert_eq!(
        found_at(&[other.path().to_owned()], &[PHOTOS, VIDEOS]),
        BTreeMap::new()
    );
}

#[test]
fn another_stores_marker_is_passed_over() {
    let root = tempfile::tempdir().unwrap();
    mark(&root.path().join("theirs"), OTHER, "o");
    // Below another store's folder nothing is looked for.
    mark(&root.path().join("theirs").join("inside"), PHOTOS, "p");
    let ours = mark(&root.path().join("ours"), PHOTOS, "p");
    assert_eq!(
        found_at(&[root.path().to_owned()], &[PHOTOS]),
        BTreeMap::from([(PHOTOS, ours)])
    );
}

#[test]
fn a_malformed_marker_is_passed_over() {
    let root = tempfile::tempdir().unwrap();
    let bad = [
        "not json".to_owned(),
        json!({"store": PHOTOS}).to_string(),
        json!({"store": PHOTOS, "proof": ""}).to_string(),
        json!({"store": PHOTOS, "proof": "x".repeat(129)}).to_string(),
        json!({"store": "photos", "proof": "p"}).to_string(),
        json!({"store": PHOTOS, "proof": 7}).to_string(),
        json!([PHOTOS, "p"]).to_string(),
    ];
    for (n, text) in bad.iter().enumerate() {
        let dir = root.path().join(format!("bad{n}"));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(MARKER), text).unwrap();
        assert!(drives::read_marker(&dir).is_none(), "{text} was read");
    }
    // A marker that is a folder is not one either.
    std::fs::create_dir_all(root.path().join("folder").join(MARKER)).unwrap();
    assert_eq!(
        found_at(&[root.path().to_owned()], &[PHOTOS]),
        BTreeMap::new()
    );
    // A folder whose marker cannot be read is still searched below.
    let below = mark(&root.path().join("bad0").join("photos"), PHOTOS, "p");
    assert_eq!(
        found_at(&[root.path().to_owned()], &[PHOTOS]),
        BTreeMap::from([(PHOTOS, below)])
    );
}

#[test]
fn an_unreadable_folder_is_passed_over() {
    let root = tempfile::tempdir().unwrap();
    mark(&root.path().join("locked").join("photos"), PHOTOS, "p");
    let videos = mark(&root.path().join("open").join("videos"), VIDEOS, "v");
    let locked = root.path().join("locked");
    let _lock = Unreadable::new(&locked);
    if std::fs::read_dir(&locked).is_ok() {
        // An elevated Windows account (GitHub's runner) reads past the
        // denial with its backup privilege: the case cannot be made here.
        eprintln!("the folder stays readable for this account: not tried");
        return;
    }
    let roots = [
        root.path().join("not there"),
        root.path().to_owned(),
        locked.clone(),
    ];
    assert_eq!(
        found_at(&roots, &[PHOTOS, VIDEOS]),
        BTreeMap::from([(VIDEOS, videos)])
    );
}

/// A folder that cannot be listed for as long as it is held: its mode on
/// Unix, a denial to everyone on Windows; given back when dropped, so that
/// the temporary folder can be removed.
struct Unreadable(PathBuf);

impl Unreadable {
    fn new(dir: &Path) -> Unreadable {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o000)).unwrap();
        }
        #[cfg(windows)]
        icacls(dir, &["/deny", "*S-1-1-0:(RD)"]);
        Unreadable(dir.to_owned())
    }
}

impl Drop for Unreadable {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o755));
        }
        #[cfg(windows)]
        icacls(&self.0, &["/remove:d", "*S-1-1-0"]);
    }
}

#[cfg(windows)]
fn icacls(dir: &Path, args: &[&str]) {
    let status = std::process::Command::new("icacls")
        .arg(dir)
        .args(args)
        .stdout(std::process::Stdio::null())
        .status()
        .unwrap();
    assert!(status.success(), "icacls {args:?}");
}

#[test]
fn the_first_root_that_has_it_wins() {
    let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let first = mark(&a.path().join("x").join("photos"), PHOTOS, "p");
    mark(b.path(), PHOTOS, "p");
    assert_eq!(
        found_at(&[a.path().to_owned(), b.path().to_owned()], &[PHOTOS]),
        BTreeMap::from([(PHOTOS, first)])
    );
    // Nothing wanted, nothing looked for.
    assert_eq!(found_at(&[a.path().to_owned()], &[]), BTreeMap::new());
}

#[test]
fn a_kept_path_is_reported_only_while_its_marker_names_the_store() {
    let root = tempfile::tempdir().unwrap();
    let folder = mark(&root.path().join("photos"), PHOTOS, "the-proof");
    let found = drives::recheck(PHOTOS, &folder).expect("the drive is there");
    assert_eq!(found.location_id, PHOTOS);
    assert_eq!(found.path, folder.to_str().unwrap());
    assert_eq!(found.proof, "the-proof");
    // Kept for another store: not reported.
    assert!(drives::recheck(VIDEOS, &folder).is_none());
    // The marker of another store now: not reported.
    mark(&folder, OTHER, "o");
    assert!(drives::recheck(PHOTOS, &folder).is_none());
    // Gone (the drive unplugged): not reported.
    std::fs::remove_dir_all(&folder).unwrap();
    assert!(drives::recheck(PHOTOS, &folder).is_none());
    // A path the server would refuse is never sent.
    let deep = root.path().join("d".repeat(250)).join("photos");
    mark(&deep, PHOTOS, "p");
    assert!(drives::recheck(PHOTOS, &deep).is_none());
}

#[test]
fn only_paths_the_server_takes_are_sent() {
    let ok = [
        r"\\nas\photos",
        r"\\nas",
        r"D:\photos",
        r"c:\",
        "/Volumes/photos",
        "/ab",
    ];
    for path in ok {
        assert_eq!(drives::sendable(Path::new(path)), Some(path.to_owned()));
    }
    let long = format!("/{}", "a".repeat(260));
    let refused = [
        r"\\\nas",
        "//nas/photos",
        "/a",
        "photos",
        r"D:photos",
        "/photos\nmore",
        "/photos\u{7f}",
        long.as_str(),
    ];
    for path in refused {
        assert_eq!(drives::sendable(Path::new(path)), None, "{path:?}");
    }
    let most = format!("/{}", "é".repeat(259));
    assert!(
        drives::sendable(Path::new(&most)).is_some(),
        "characters are counted"
    );
}

#[test]
fn a_chosen_folder_is_kept_when_its_marker_names_the_store() {
    let data = tempfile::tempdir().unwrap();
    let drive = tempfile::tempdir().unwrap();
    let folder = mark(&drive.path().join("photos"), PHOTOS, "p");
    let kept = drives::choose(data.path(), PHOTOS, &folder).unwrap();
    assert_eq!(kept, folder);
    assert_eq!(settings::load(data.path()).drives[&PHOTOS], folder);
    // The other settings are left as they were.
    let mut with_more = settings::load(data.path());
    with_more.force_software = true;
    settings::save(data.path(), &with_more).unwrap();
    let videos = mark(&drive.path().join("videos"), VIDEOS, "v");
    drives::choose(data.path(), VIDEOS, &videos).unwrap();
    let kept = settings::load(data.path());
    assert!(kept.force_software);
    assert_eq!(kept.drives.len(), 2);
}

#[test]
fn a_chosen_folder_of_another_store_is_refused() {
    let data = tempfile::tempdir().unwrap();
    let drive = tempfile::tempdir().unwrap();
    let theirs = mark(&drive.path().join("theirs"), OTHER, "o");
    assert!(matches!(
        drives::choose(data.path(), PHOTOS, &theirs),
        Err(ChooseError::NotThatStore)
    ));
    let empty = drive.path().join("empty");
    std::fs::create_dir_all(&empty).unwrap();
    assert!(matches!(
        drives::choose(data.path(), PHOTOS, &empty),
        Err(ChooseError::NotThatStore)
    ));
    assert!(settings::load(data.path()).drives.is_empty());
}

#[test]
fn the_kept_paths_are_read_each_on_its_own() {
    let data = tempfile::tempdir().unwrap();
    let path = if cfg!(windows) {
        r"D:\photos"
    } else {
        "/Volumes/photos"
    };
    std::fs::write(
        data.path().join("settings.json"),
        json!({
            "forceSoftware": true,
            "drives": {
                PHOTOS.to_string(): path,
                "not an id": path,
                VIDEOS.to_string(): "relative",
                OTHER.to_string(): 7,
            },
        })
        .to_string(),
    )
    .unwrap();
    let kept = settings::load(data.path());
    assert!(kept.force_software);
    assert_eq!(kept.drives, BTreeMap::from([(PHOTOS, PathBuf::from(path))]));
    // A file whose drives are not an object has none.
    std::fs::write(
        data.path().join("settings.json"),
        json!({"drives": [path]}).to_string(),
    )
    .unwrap();
    assert!(settings::load(data.path()).drives.is_empty());
}

// The finder in the engine's loop, on a paused clock: the check-in is a fake.

mod support;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use engine::api::{CheckIn, CheckInAnswer, Credentials, WantedDrive};
use engine::engine::{
    CheckInCall, CheckInFuture, Config, Engine, GpuSearch, Handle, Status, ToolsPresent, Tuning,
};
use engine::host::Host;
use engine::job::Waits;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::time::Instant;
use url::Url;

/// The check-in's wait in these tests.
const EVERY: Duration = Duration::from_secs(60);
/// The wait between searches while a drive is missing.
const TEN_MINUTES: u64 = 600;

/// A machine with room to spare, whose drives are looked for from `roots`;
/// each search is told by the time it asked for them.
struct Machine {
    roots: Vec<PathBuf>,
    asked: UnboundedSender<Instant>,
}

impl Host for Machine {
    fn free_space(&self, _dir: &Path) -> std::io::Result<u64> {
        Ok(1 << 40)
    }
    fn keep_awake(&self, _on: bool) {}
    fn drive_roots(&self) -> Vec<PathBuf> {
        let _ = self.asked.send(Instant::now());
        self.roots.clone()
    }
}

type Wanted = Box<dyn Fn(usize) -> Vec<WantedDrive> + Send + Sync>;

/// Tells each check-in's body, and answers the drives `wanted` says for its
/// number, from 0.
struct Wants {
    calls: AtomicUsize,
    seen: UnboundedSender<CheckIn>,
    wanted: Wanted,
}

impl CheckInCall for Wants {
    fn check_in<'a>(&'a self, body: &'a CheckIn) -> CheckInFuture<'a> {
        let n = self.calls.fetch_add(1, Ordering::SeqCst);
        let _ = self.seen.send(body.clone());
        let drives = (self.wanted)(n);
        Box::pin(async move {
            Ok(CheckInAnswer {
                name: "Studio PC".into(),
                cancelled: false,
                job: None,
                drives,
            })
        })
    }
}

fn want(id: Uuid, name: &str) -> WantedDrive {
    WantedDrive {
        location_id: id,
        name: name.into(),
    }
}

/// An engine on `data`, whose check-ins answer `wanted`, and whose roots are
/// `roots`, each search told by the time it asked for them.
struct Rig {
    handle: Handle,
    bodies: UnboundedReceiver<CheckIn>,
    searches: UnboundedReceiver<Instant>,
}

fn rig(
    data: &Path,
    roots: Vec<PathBuf>,
    wanted: impl Fn(usize) -> Vec<WantedDrive> + Send + Sync + 'static,
) -> Rig {
    let (seen, bodies) = unbounded_channel();
    let (asked, searches) = unbounded_channel();
    let fake = Arc::new(Wants {
        calls: AtomicUsize::new(0),
        seen,
        wanted: Box::new(wanted),
    });
    let config = Config {
        credentials: Credentials {
            server: Url::parse("http://127.0.0.1:9/").unwrap(),
            key: "lk_secret_key_value".into(),
            account: "ana".into(),
        },
        app_version: engine::VERSION.into(),
        data_dir: data.to_owned(),
        scratch_dir: data.to_owned(),
        tools: support::tools(),
        check_in_every: EVERY,
        tools_present: ToolsPresent::always(),
    };
    let handle = Engine::start_with(
        config,
        Arc::new(Machine { roots, asked }),
        Tuning {
            waits: Waits::default(),
            check_in: Some(fake),
            job: None,
            gpu: GpuSearch::Found(None),
        },
    )
    .expect("the engine starts");
    Rig {
        handle,
        bodies,
        searches,
    }
}

async fn next<T>(rx: &mut UnboundedReceiver<T>, what: &str) -> T {
    // On the paused clock the bound passes at once when nothing else is due.
    tokio::time::timeout(Duration::from_secs(3600), rx.recv())
        .await
        .unwrap_or_else(|_| panic!("no {what} within an hour"))
        .unwrap()
}

/// Nothing comes on `rx` for `wait`.
async fn none_for<T: std::fmt::Debug>(rx: &mut UnboundedReceiver<T>, wait: Duration) {
    if let Ok(got) = tokio::time::timeout(wait, rx.recv()).await {
        panic!("{got:?} came");
    }
}

async fn until_status(h: &Handle, what: &str, test: impl Fn(&Status) -> bool) -> Status {
    let mut status = h.status();
    let wait = status.wait_for(|s| test(s));
    match tokio::time::timeout(Duration::from_secs(3600), wait).await {
        Ok(Ok(s)) => s.clone(),
        _ => panic!("{what} never came: {:?}", h.status().borrow()),
    }
}

fn keep(data: &Path, drives: &[(Uuid, &Path)]) {
    settings::update(data, |kept| {
        for (id, path) in drives {
            kept.drives.insert(*id, path.to_path_buf());
        }
    })
    .unwrap();
}

/// Each check-in reads the kept paths again and sends only those whose
/// marker still names their store, with the marker's proof; `drives` is sent
/// when none is found too.
#[tokio::test(start_paused = true)]
async fn the_check_in_sends_the_drives_read_again() {
    let data = tempfile::tempdir().unwrap();
    let drive = tempfile::tempdir().unwrap();
    let photos = mark(&drive.path().join("photos"), PHOTOS, "photos-proof");
    let theirs = mark(&drive.path().join("theirs"), OTHER, "o");
    keep(
        data.path(),
        &[
            (PHOTOS, &photos),
            (VIDEOS, &theirs),
            (OTHER, &drive.path().join("gone")),
        ],
    );
    let mut rig = rig(data.path(), Vec::new(), |_| Vec::new());
    let first = next(&mut rig.bodies, "check-in").await;
    let drives = first.drives.clone().expect("drives are sent");
    assert_eq!(drives.len(), 1, "{drives:?}");
    assert_eq!(drives[0].location_id, PHOTOS);
    assert_eq!(drives[0].path, photos.to_str().unwrap());
    assert_eq!(drives[0].proof, "photos-proof");
    let text = serde_json::to_value(&first).unwrap();
    assert_eq!(text["drives"][0]["proof"], "photos-proof");

    std::fs::remove_file(photos.join(MARKER)).unwrap();
    let second = next(&mut rig.bodies, "check-in").await;
    assert_eq!(second.drives, Some(Vec::new()));
    assert_eq!(serde_json::to_value(&second).unwrap()["drives"], json!([]));
    rig.handle.stop().await;
}

/// The search runs at the first answer that wants a drive not found, again
/// every ten minutes while one is missing, at once when the answer names a
/// new one, and at once when asked for.
#[tokio::test(start_paused = true)]
async fn the_search_runs_for_a_new_drive_and_every_ten_minutes_while_one_is_missing() {
    let data = tempfile::tempdir().unwrap();
    // The 25th check-in (from 0) names one more drive: 25 minutes in.
    let mut rig = rig(data.path(), Vec::new(), |n| {
        let mut wanted = vec![want(PHOTOS, "photos")];
        if n >= 25 {
            wanted.push(want(VIDEOS, "videos"));
        }
        wanted
    });
    let start = Instant::now();
    let mut at = Vec::new();
    for _ in 0..5 {
        at.push((next(&mut rig.searches, "search").await - start).as_secs());
    }
    assert_eq!(
        at,
        [
            0,
            TEN_MINUTES,
            2 * TEN_MINUTES,
            25 * 60,
            25 * 60 + TEN_MINUTES
        ]
    );
    let s = rig.handle.status().borrow().clone();
    assert_eq!(s.drives.len(), 2);
    assert!(s.drives.iter().all(|d| d.path.is_none()));
    assert_eq!(s.drives[0].name, "photos");

    // "search again": at once.
    let asked = Instant::now();
    rig.handle.search_drives();
    assert_eq!(next(&mut rig.searches, "search").await, asked);
    rig.handle.stop().await;
}

/// A drive whose kept path is read again is found: no search is made.
#[tokio::test(start_paused = true)]
async fn no_search_while_every_drive_is_found() {
    let data = tempfile::tempdir().unwrap();
    let drive = tempfile::tempdir().unwrap();
    let photos = mark(&drive.path().join("photos"), PHOTOS, "p");
    keep(data.path(), &[(PHOTOS, &photos)]);
    let mut rig = rig(data.path(), vec![drive.path().to_owned()], |_| {
        vec![want(PHOTOS, "photos")]
    });
    let s = until_status(&rig.handle, "the drive found", |s| !s.drives.is_empty()).await;
    assert_eq!(s.drives[0].path.as_deref(), photos.to_str());
    none_for(&mut rig.searches, Duration::from_secs(3 * TEN_MINUTES)).await;
    rig.handle.stop().await;
}

/// What the search finds is kept, shown and sent from the next check-in on,
/// and no search follows.
#[tokio::test(start_paused = true)]
async fn a_drive_found_by_the_search_is_kept_and_sent() {
    let data = tempfile::tempdir().unwrap();
    let drive = tempfile::tempdir().unwrap();
    let videos = mark(&drive.path().join("media").join("videos"), VIDEOS, "v");
    let mut rig = rig(data.path(), vec![drive.path().to_owned()], |_| {
        vec![want(VIDEOS, "videos")]
    });
    next(&mut rig.searches, "search").await;
    let s = until_status(&rig.handle, "the drive found", |s| {
        s.drives.first().is_some_and(|d| d.path.is_some()) && !s.searching_drives
    })
    .await;
    assert_eq!(s.drives[0].path.as_deref(), videos.to_str());
    assert_eq!(settings::load(data.path()).drives[&VIDEOS], videos);
    let mut sent = None;
    for _ in 0..3 {
        let body = next(&mut rig.bodies, "check-in").await;
        if body.drives.as_ref().is_some_and(|d| !d.is_empty()) {
            sent = body.drives;
            break;
        }
    }
    let sent = sent.expect("the drive found is sent");
    assert_eq!(sent[0].location_id, VIDEOS);
    assert_eq!(sent[0].proof, "v");
    none_for(&mut rig.searches, Duration::from_secs(3 * TEN_MINUTES)).await;
    rig.handle.stop().await;
}

/// A folder chosen in the picker and kept (`drives::choose`) is given to the
/// engine: shown found, and sent from the next check-in on.
#[tokio::test(start_paused = true)]
async fn a_chosen_folder_is_sent_from_the_next_check_in() {
    let data = tempfile::tempdir().unwrap();
    let drive = tempfile::tempdir().unwrap();
    let photos = mark(
        &drive.path().join("deep").join("down").join("photos"),
        PHOTOS,
        "p",
    );
    let mut rig = rig(data.path(), vec![drive.path().to_owned()], |_| {
        vec![want(PHOTOS, "photos")]
    });
    next(&mut rig.searches, "search").await;
    let kept = drives::choose(data.path(), PHOTOS, &photos).unwrap();
    rig.handle.drive_chosen(PHOTOS, kept);
    let s = until_status(&rig.handle, "the drive chosen", |s| {
        s.drives.first().is_some_and(|d| d.path.is_some())
    })
    .await;
    assert_eq!(s.drives[0].path.as_deref(), photos.to_str());
    let mut sent = false;
    for _ in 0..3 {
        let body = next(&mut rig.bodies, "check-in").await;
        if body.drives.unwrap().iter().any(|d| d.location_id == PHOTOS) {
            sent = true;
            break;
        }
    }
    assert!(sent, "the folder chosen is not sent");
    rig.handle.stop().await;
}
