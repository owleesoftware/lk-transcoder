//! The finder of drives. A drive is a folder that holds a store's originals,
//! known by its marker, `.lightkeeper-store`: `{"store": "<location id>",
//! "proof": "<secret>", "claimedAt": "<time>"}`, written by the web client
//! when the store was claimed. No path is ever typed: the server names the
//! drives it wants found (`WantedDrive`), and this app looks for each one's
//! marker from the places the system has (`Host::drive_roots`), or is given its
//! folder in the system's picker (`choose`). What it found is kept in the
//! settings (`drives`) and, at each check-in, read again: only a folder whose
//! marker still names its store is reported, with the marker's proof.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::io::Read;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use tokio::task::JoinHandle;
use uuid::Uuid;

use crate::api::{FoundDrive, WantedDrive};
use crate::engine::DriveStatus;
use crate::settings;

/// The marker's name, in the drive's folder.
pub const MARKER: &str = ".lightkeeper-store";
/// How far below a root a marker is looked for.
const DEPTH: usize = 2;
/// The most of a marker that is read: a real one is a hundred bytes or so.
const MARKER_BYTES: u64 = 64 * 1024;
/// The longest proof the server takes.
const PROOF_CHARS: usize = 128;
/// The shortest and longest path the server takes, in characters.
const PATH_CHARS: std::ops::RangeInclusive<usize> = 3..=260;
/// Folders never searched (besides names that start with `.` or `$`): the
/// system's own and the programs', where no one keeps a library, and which
/// are large. Told apart without regard to case, as Windows names are.
const SKIPPED: [&str; 7] = [
    "System Volume Information",
    "Windows",
    "Program Files",
    "Program Files (x86)",
    "ProgramData",
    "AppData",
    "node_modules",
];

/// What a marker says.
#[derive(Clone, PartialEq, Eq)]
pub struct Marker {
    pub store: Uuid,
    pub proof: String,
}

impl std::fmt::Debug for Marker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Marker")
            .field("store", &self.store)
            .field("proof", &"***")
            .finish()
    }
}

/// The marker in `folder`, or none: missing, unreadable, not a file, or not
/// a store's id with a proof of 1 to 128 characters.
pub fn read_marker(folder: &Path) -> Option<Marker> {
    #[derive(Deserialize)]
    struct Written {
        store: Uuid,
        proof: String,
    }
    let file = std::fs::File::open(folder.join(MARKER)).ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(MARKER_BYTES).read_to_end(&mut bytes).ok()?;
    // An object only: a derived struct would take an array of its fields too.
    let serde_json::Value::Object(fields) = serde_json::from_slice(&bytes).ok()? else {
        return None;
    };
    let written: Written = serde_json::from_value(fields.into()).ok()?;
    let chars = written.proof.chars().count();
    (1..=PROOF_CHARS).contains(&chars).then_some(Marker {
        store: written.store,
        proof: written.proof,
    })
}

/// A drive found by the search: its folder and its marker's proof.
#[derive(Clone, PartialEq, Eq)]
pub struct Found {
    pub path: PathBuf,
    pub proof: String,
}

impl std::fmt::Debug for Found {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Found")
            .field("path", &self.path)
            .field("proof", &"***")
            .finish()
    }
}

/// What a search found, by the store's location id.
pub type Searched = BTreeMap<Uuid, Found>;

/// Looks for the markers of the `wanted` stores from each root in turn: at
/// the root, then one and two levels down, the shallower first. A folder
/// whose name starts with `.` or `$`, or is one of `SKIPPED`, is not entered,
/// nor is the folder of any store (another's included); a folder that cannot
/// be listed is passed over. The first folder found for a store is its own.
/// Paths are kept as the system can be given them again, without the `\\?\`
/// prefix.
pub fn search(roots: &[PathBuf], wanted: &BTreeSet<Uuid>) -> Searched {
    let mut found = BTreeMap::new();
    for root in roots {
        if found.len() == wanted.len() {
            break;
        }
        let mut queue = VecDeque::from([(root.clone(), 0)]);
        while let Some((folder, depth)) = queue.pop_front() {
            if let Some(marker) = read_marker(&folder) {
                if wanted.contains(&marker.store) && !found.contains_key(&marker.store) {
                    found.insert(
                        marker.store,
                        Found {
                            path: dunce::simplified(&folder).to_owned(),
                            proof: marker.proof,
                        },
                    );
                }
                continue;
            }
            if depth == DEPTH {
                continue;
            }
            let Ok(entries) = std::fs::read_dir(&folder) else {
                continue;
            };
            let mut below: Vec<PathBuf> = entries
                .filter_map(Result::ok)
                .filter(|entry| searched(&entry.file_name().to_string_lossy()))
                .filter(is_folder)
                .map(|entry| entry.path())
                .collect();
            below.sort();
            queue.extend(below.into_iter().map(|path| (path, depth + 1)));
        }
    }
    found
}

fn searched(name: &str) -> bool {
    !name.starts_with('.')
        && !name.starts_with('$')
        && !SKIPPED
            .iter()
            .any(|skipped| skipped.eq_ignore_ascii_case(name))
}

/// A folder, or a link to one (a junction to another disk, say).
fn is_folder(entry: &std::fs::DirEntry) -> bool {
    match entry.file_type() {
        Ok(kind) if kind.is_dir() => true,
        Ok(kind) if kind.is_symlink() => std::fs::metadata(entry.path()).is_ok_and(|m| m.is_dir()),
        _ => false,
    }
}

/// The drive kept at `path` for `location`, read again: reported only while
/// its marker names that store, and only when the server takes its path.
pub fn recheck(location: Uuid, path: &Path) -> Option<FoundDrive> {
    let marker = read_marker(path).filter(|marker| marker.store == location)?;
    Some(FoundDrive {
        location_id: location,
        path: sendable(path)?,
        proof: marker.proof,
    })
}

/// `path` as the server takes it, or none: 3 to 260 characters, no control
/// character, and either `\\host...` (not `\\\`), `X:\...` or `/...` (not
/// `//`). The server refuses a whole check-in that holds any other.
pub fn sendable(path: &Path) -> Option<String> {
    let text = path.to_str()?;
    let chars = text.chars().count();
    if !PATH_CHARS.contains(&chars) || text.chars().any(char::is_control) {
        return None;
    }
    let bytes = text.as_bytes();
    let unc = text.starts_with(r"\\") && !text.starts_with(r"\\\");
    let letter = bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && bytes[2] == b'\\';
    let unix = text.starts_with('/') && !text.starts_with("//");
    (unc || letter || unix).then(|| text.to_owned())
}

/// Why a folder chosen in the picker was not kept.
#[derive(Debug, thiserror::Error)]
pub enum ChooseError {
    /// Its marker is missing, cannot be read, or names another store.
    #[error("that folder is not the store's")]
    NotThatStore,
    /// The settings could not be saved.
    #[error("the settings could not be saved: {0}")]
    Settings(std::io::Error),
}

/// Keeps `folder` as the drive of `location` when its marker names that
/// store, and answers the path kept.
pub fn choose(data_dir: &Path, location: Uuid, folder: &Path) -> Result<PathBuf, ChooseError> {
    let folder = dunce::simplified(folder).to_owned();
    if read_marker(&folder).is_none_or(|marker| marker.store != location) {
        return Err(ChooseError::NotThatStore);
    }
    settings::update(data_dir, |kept| {
        kept.drives.insert(location, folder.clone());
    })
    .map_err(ChooseError::Settings)?;
    Ok(folder)
}

/// A read again of a kept drive, on a thread that may wait.
type Reading = JoinHandle<Option<FoundDrive>>;

/// The reads again of the kept drives for one check-in: those it waits for,
/// then what each found.
#[derive(Default)]
pub(crate) struct Reads {
    waited: Vec<(Uuid, PathBuf, Reading)>,
    done: Vec<(Uuid, PathBuf, Option<FoundDrive>)>,
}

impl Reads {
    /// Waits for every read; a read that panicked found nothing.
    pub(crate) async fn finish(mut self) -> Reads {
        for (id, path, reading) in std::mem::take(&mut self.waited) {
            let found = reading.await.ok().flatten();
            self.done.push((id, path, found));
        }
        self
    }

    /// The drives the check-in reports.
    pub(crate) fn found(&self) -> Vec<FoundDrive> {
        self.done
            .iter()
            .filter_map(|(_, _, found)| found.clone())
            .collect()
    }
}

/// The engine's side of the finder: the drives the server wants, the
/// folders kept, and those found at the last look.
pub(crate) struct Finder {
    wanted: Vec<WantedDrive>,
    kept: BTreeMap<Uuid, PathBuf>,
    /// Read again at the last look, found by a search, or chosen: the next
    /// check-in waits for these drives' reads.
    found: BTreeMap<Uuid, PathBuf>,
    /// Reads of drives missing at the last look, which no check-in waits
    /// for: a share that does not answer (a computer turned off) can take
    /// the system's whole timeout. Their answer counts at the next check-in
    /// after it comes.
    slow: HashMap<Uuid, (PathBuf, Reading)>,
}

impl Finder {
    /// Every drive kept counts as found until it is read again, so that the
    /// first check-in waits for all of them and reports none falsely gone.
    pub(crate) fn new(kept: BTreeMap<Uuid, PathBuf>) -> Finder {
        Finder {
            wanted: Vec::new(),
            found: kept.clone(),
            kept,
            slow: HashMap::new(),
        }
    }

    /// Starts the reads again for a check-in.
    pub(crate) fn read_again(&mut self) -> Reads {
        let mut reads = Reads::default();
        for (id, path) in &self.kept {
            if let Some((read_path, reading)) = self.slow.remove(id)
                && read_path == *path
            {
                if reading.is_finished() {
                    reads.waited.push((*id, read_path, reading));
                } else {
                    self.slow.insert(*id, (read_path, reading));
                }
                continue;
            }
            let reading = tokio::task::spawn_blocking({
                let (id, path) = (*id, path.clone());
                move || recheck(id, &path)
            });
            if self.found.contains_key(id) {
                reads.waited.push((*id, path.clone(), reading));
            } else {
                self.slow.insert(*id, (path.clone(), reading));
            }
        }
        reads
    }

    /// Takes in what the reads found. A read of a path no longer kept (one
    /// chosen meanwhile) says nothing.
    pub(crate) fn read(&mut self, reads: Reads) {
        for (id, path, found) in reads.done {
            if self.kept.get(&id) != Some(&path) {
                continue;
            }
            if found.is_some() {
                self.found.insert(id, path);
            } else {
                self.found.remove(&id);
            }
        }
    }

    /// Takes the drives the server wants now; answers whether it names one
    /// it did not before that is not found.
    pub(crate) fn want(&mut self, wanted: Vec<WantedDrive>) -> bool {
        let gained = wanted.iter().any(|drive| {
            !self.found.contains_key(&drive.location_id)
                && !self
                    .wanted
                    .iter()
                    .any(|before| before.location_id == drive.location_id)
        });
        self.wanted = wanted;
        gained
    }

    /// The drives wanted and not found.
    pub(crate) fn missing(&self) -> BTreeSet<Uuid> {
        self.wanted
            .iter()
            .map(|drive| drive.location_id)
            .filter(|id| !self.found.contains_key(id))
            .collect()
    }

    /// Takes what a search found (and kept).
    pub(crate) fn found(&mut self, searched: Searched) {
        for (id, drive) in searched {
            self.chosen(id, drive.path);
        }
    }

    /// Takes a folder found or chosen (and kept).
    pub(crate) fn chosen(&mut self, id: Uuid, path: PathBuf) {
        self.slow.remove(&id);
        self.kept.insert(id, path.clone());
        self.found.insert(id, path);
    }

    pub(crate) fn status(&self) -> Vec<DriveStatus> {
        self.wanted
            .iter()
            .map(|drive| DriveStatus {
                location_id: drive.location_id,
                name: drive.name.clone(),
                path: self
                    .found
                    .get(&drive.location_id)
                    .map(|path| path.to_string_lossy().into_owned()),
            })
            .collect()
    }
}
