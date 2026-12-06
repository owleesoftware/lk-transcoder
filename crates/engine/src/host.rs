//! What only the machine knows. `src-tauri` gives the real one, tests a fake.

use std::path::{Path, PathBuf};

pub trait Host: Send + Sync {
    /// The bytes free on the volume that holds `dir`.
    fn free_space(&self, dir: &Path) -> std::io::Result<u64>;
    /// Asks the machine not to sleep while a job runs (`true`), or lets it (`false`).
    fn keep_awake(&self, on: bool);
    /// The places a drive the server wants is looked for from: the drive
    /// letters and the network's shares on Windows, the folders of
    /// `/Volumes` on a Mac. Asked on a thread that may wait, at each search;
    /// none by default.
    fn drive_roots(&self) -> Vec<PathBuf> {
        Vec::new()
    }
}
