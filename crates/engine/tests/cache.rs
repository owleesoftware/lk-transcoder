use std::fs;
use std::time::{Duration, SystemTime};

use engine::cache::{Cache, KEPT_FOR};
use uuid::Uuid;

const DAY: Duration = Duration::from_secs(24 * 60 * 60);

fn object(n: u128) -> Uuid {
    Uuid::from_u128(n)
}

/// Writes a whole part of `bytes` bytes and keeps it as `object` at `now`.
fn keep(cache: &Cache, object: Uuid, bytes: usize, now: SystemTime) {
    fs::write(cache.part_path(object), vec![7u8; bytes]).unwrap();
    cache.keep(object, bytes as u64, now).unwrap();
}

#[test]
fn cache_keeps_for_seven_days() {
    let dir = tempfile::tempdir().unwrap();
    let cache = Cache::open(dir.path()).unwrap();
    assert!(dir.path().join("originals").is_dir());
    let t0 = SystemTime::now();
    let (a, b) = (object(1), object(2));

    keep(&cache, a, 100, t0);
    let path = cache.get(a, 100, t0).expect("found with its size");
    assert_eq!(path.file_name().unwrap().to_str().unwrap(), a.to_string());
    assert!(cache.get(a, 99, t0).is_none(), "another size is not found");
    assert!(cache.get(b, 100, t0).is_none());
    assert!(!cache.part_path(a).exists());
    assert_eq!(
        cache.part_path(a).file_name().unwrap().to_str().unwrap(),
        format!("{a}.part")
    );

    // Exactly seven days is not yet more than seven days.
    assert_eq!(cache.sweep(t0 + KEPT_FOR, None).unwrap(), 0);
    assert!(path.exists());
    assert_eq!(
        cache
            .sweep(t0 + KEPT_FOR + Duration::from_secs(1), None)
            .unwrap(),
        100
    );
    assert!(!path.exists());
    assert_eq!(cache.bytes(), 0);
}

#[test]
fn use_renews_the_seven_days() {
    let dir = tempfile::tempdir().unwrap();
    let cache = Cache::open(dir.path()).unwrap();
    let t0 = SystemTime::now();
    let (a, b) = (object(1), object(2));
    keep(&cache, a, 10, t0);
    keep(&cache, b, 20, t0);
    assert!(cache.get(a, 10, t0 + 6 * DAY).is_some());
    assert_eq!(cache.sweep(t0 + 8 * DAY, None).unwrap(), 20);
    assert!(cache.get(a, 10, t0 + 8 * DAY).is_some());
    assert!(cache.get(b, 20, t0 + 8 * DAY).is_none());
}

#[test]
fn parts_go_and_the_one_in_use_stays() {
    let dir = tempfile::tempdir().unwrap();
    let cache = Cache::open(dir.path()).unwrap();
    let t0 = SystemTime::now();
    let (a, b, c) = (object(1), object(2), object(3));
    keep(&cache, a, 10, t0);
    keep(&cache, b, 20, t0);
    fs::write(cache.part_path(c), [1u8; 5]).unwrap();
    assert_eq!(cache.bytes(), 30, "a part is not counted");

    // A part goes at any sweep, even a young one; an old kept file in use stays.
    assert_eq!(cache.sweep(t0, None).unwrap(), 5);
    assert!(!cache.part_path(c).exists());
    fs::write(cache.part_path(c), [1u8; 5]).unwrap();
    assert_eq!(cache.sweep(t0 + 30 * DAY, Some(a)).unwrap(), 25);
    assert!(cache.get(a, 10, t0 + 30 * DAY).is_some());
    assert!(!cache.part_path(c).exists());

    fs::write(cache.part_path(a), [1u8; 3]).unwrap();
    fs::write(cache.part_path(c), [1u8; 5]).unwrap();
    assert_eq!(cache.clear(Some(a)).unwrap(), 5);
    assert!(
        cache.part_path(a).exists(),
        "the part of the object in use stays"
    );
    assert!(cache.get(a, 10, t0).is_some());
    assert_eq!(cache.clear(None).unwrap(), 13);
    assert_eq!(cache.bytes(), 0);
}

#[test]
fn strangers_are_left_alone() {
    let dir = tempfile::tempdir().unwrap();
    let cache = Cache::open(dir.path()).unwrap();
    let t0 = SystemTime::now();
    let originals = dir.path().join("originals");
    fs::write(originals.join("notes.txt"), [0u8; 50]).unwrap();
    fs::write(originals.join("ABCDEF.part"), [0u8; 50]).unwrap();
    fs::create_dir(originals.join(object(9).to_string())).unwrap();
    keep(&cache, object(1), 10, t0);
    assert_eq!(cache.bytes(), 10);
    assert_eq!(cache.clear(None).unwrap(), 10);
    assert!(originals.join("notes.txt").exists());
    assert!(originals.join("ABCDEF.part").exists());
    assert!(originals.join(object(9).to_string()).is_dir());
}

#[test]
fn keep_refuses_a_part_of_the_wrong_size() {
    let dir = tempfile::tempdir().unwrap();
    let cache = Cache::open(dir.path()).unwrap();
    let a = object(1);
    fs::write(cache.part_path(a), [1u8; 9]).unwrap();
    assert!(cache.keep(a, 10, SystemTime::now()).is_err());
    assert!(!cache.part_path(a).exists());
    assert!(cache.get(a, 9, SystemTime::now()).is_none());
}
