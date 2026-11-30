//! The originals downloaded, kept for seven days after their last use, under
//! `<scratch root>/originals/<object id>` with no extension (the scratch root
//! is the data folder, or the app's folder in the one the person chose).
//!
//! The clock is always given, never read here. "Last use" is the file's
//! modification time, set by `get` and `keep`.

use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use uuid::Uuid;

/// How long an original is kept after its last use.
pub const KEPT_FOR: Duration = Duration::from_secs(7 * 24 * 60 * 60);

const PART: &str = ".part";

pub struct Cache {
    dir: PathBuf,
}

/// What a name in the directory is.
enum Entry {
    Kept(Uuid),
    Part(Uuid),
}

/// Only names this cache writes: the canonical text of a `Uuid`, with `.part` or without.
/// Anything else (a stray file, a folder) is not the cache's and is left alone.
fn known(name: &str) -> Option<Entry> {
    let (id, part) = match name.strip_suffix(PART) {
        Some(id) => (id, true),
        None => (name, false),
    };
    let object = Uuid::parse_str(id).ok()?;
    if object.to_string() != id {
        return None;
    }
    Some(if part {
        Entry::Part(object)
    } else {
        Entry::Kept(object)
    })
}

fn touch(path: &Path, now: SystemTime) -> io::Result<()> {
    let file: File = OpenOptions::new().write(true).open(path)?;
    file.set_modified(now)
}

impl Cache {
    /// Creates `<scratch root>/originals` when it is missing.
    pub fn open(scratch_root: &Path) -> io::Result<Cache> {
        let dir = scratch_root.join("originals");
        fs::create_dir_all(&dir)?;
        Ok(Cache { dir })
    }

    /// The directory of the cache, where the free space is asked.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    // A `Uuid` written as text holds only hex digits and hyphens, never a
    // separator or a dot: no object identifier from a server can name another
    // directory.
    fn path_of(&self, object: Uuid) -> PathBuf {
        self.dir.join(object.to_string())
    }

    /// The file of that object when it is there with that size; marks it used at `now`.
    pub fn get(&self, object: Uuid, size: u64, now: SystemTime) -> Option<PathBuf> {
        let path = self.path_of(object);
        let meta = fs::symlink_metadata(&path).ok()?;
        if !meta.is_file() || meta.len() != size {
            return None;
        }
        touch(&path, now).ok()?;
        Some(path)
    }

    /// Where the download of that object is written: `<object id>.part`.
    pub fn part_path(&self, object: Uuid) -> PathBuf {
        self.dir.join(format!("{object}{PART}"))
    }

    /// Renames the part to its name when its size is `size`; otherwise removes it and fails.
    pub fn keep(&self, object: Uuid, size: u64, now: SystemTime) -> io::Result<PathBuf> {
        let part = self.part_path(object);
        let len = fs::metadata(&part)?.len();
        if len != size {
            let _ = fs::remove_file(&part);
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("the part holds {len} bytes, not {size}"),
            ));
        }
        let path = self.path_of(object);
        fs::rename(&part, &path)?;
        touch(&path, now)?;
        Ok(path)
    }

    /// Removes the kept files last used more than `KEPT_FOR` before `now`, and every
    /// part; never what is of `in_use`. Answers the bytes freed, parts included.
    /// A name that is not an object's is left alone and not counted.
    pub fn sweep(&self, now: SystemTime, in_use: Option<Uuid>) -> io::Result<u64> {
        // A file whose time is in the future (a clock that moved back) is not
        // older than now, so it stays until the clock catches up.
        self.remove(in_use, |modified| {
            now.duration_since(modified).is_ok_and(|age| age > KEPT_FOR)
        })
    }

    /// Removes every kept file and every part but what is of `in_use`.
    pub fn clear(&self, in_use: Option<Uuid>) -> io::Result<u64> {
        self.remove(in_use, |_| true)
    }

    fn remove(
        &self,
        in_use: Option<Uuid>,
        kept_goes: impl Fn(SystemTime) -> bool,
    ) -> io::Result<u64> {
        let mut freed = 0;
        for entry in fs::read_dir(&self.dir)? {
            let entry = entry?;
            let Some(kind) = entry.file_name().to_str().and_then(known) else {
                continue;
            };
            let Ok(meta) = fs::symlink_metadata(entry.path()) else {
                continue;
            };
            if !meta.is_file() {
                continue;
            }
            let (object, goes) = match kind {
                Entry::Part(object) => (object, true),
                Entry::Kept(object) => (object, meta.modified().is_ok_and(&kept_goes)),
            };
            if goes && in_use != Some(object) {
                match fs::remove_file(entry.path()) {
                    Ok(()) => freed += meta.len(),
                    Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                    Err(e) => return Err(e),
                }
            }
        }
        Ok(freed)
    }

    /// The bytes of the kept files; parts are not counted.
    pub fn bytes(&self) -> u64 {
        let Ok(entries) = fs::read_dir(&self.dir) else {
            return 0;
        };
        entries
            .filter_map(Result::ok)
            .filter(|e| matches!(e.file_name().to_str().and_then(known), Some(Entry::Kept(_))))
            .filter_map(|e| fs::symlink_metadata(e.path()).ok())
            .filter(|m| m.is_file())
            .map(|m| m.len())
            .sum()
    }
}
