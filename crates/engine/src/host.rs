//! What only the machine knows. `src-tauri` gives the real one, tests a fake.

use std::path::Path;

pub trait Host: Send + Sync {
    /// The bytes free on the volume that holds `dir`.
    fn free_space(&self, dir: &Path) -> std::io::Result<u64>;
    /// Asks the machine not to sleep while a job runs (`true`), or lets it (`false`).
    fn keep_awake(&self, on: bool);
}
