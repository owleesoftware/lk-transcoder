//! The forced update. At startup a release build asks the latest release on
//! GitHub whether a newer version is out; while one is, the engine is never
//! started, so an old version never checks in. A debug build never asks.

use std::future::Future;
use std::time::Duration;

use tauri::{AppHandle, Runtime};
use tauri_plugin_updater::{Update, UpdaterExt};
use tokio::sync::{Mutex, OnceCell};

/// How long the check may take before the app goes on without it.
pub const CHECK_LIMIT: Duration = Duration::from_secs(10);

/// What `check` answers within `limit`: nothing for an error, or for no answer in time.
pub async fn within<T, E>(
    limit: Duration,
    check: impl Future<Output = Result<Option<T>, E>>,
) -> Option<T> {
    tokio::time::timeout(limit, check).await.ok()?.ok()?
}

/// The one check of this run and the update it found.
#[derive(Default)]
pub struct Updates {
    newer: OnceCell<Option<String>>,
    found: Mutex<Option<Update>>,
}

impl Updates {
    /// The newer version, or nothing. The first call checks; a later one
    /// waits for the same answer.
    pub async fn check<R: Runtime>(&self, handle: &AppHandle<R>) -> Option<String> {
        self.newer
            .get_or_init(|| async {
                if cfg!(debug_assertions) {
                    return None;
                }
                let update = within(CHECK_LIMIT, async {
                    match handle.updater() {
                        Ok(updater) => updater.check().await,
                        Err(error) => Err(error),
                    }
                })
                .await?;
                let version = update.version.clone();
                *self.found.lock().await = Some(update);
                Some(version)
            })
            .await
            .clone()
    }

    /// Downloads the update the check found, checks its signature, installs
    /// it and restarts. On Windows the installer ends the app itself, in
    /// `passive` mode, and starts the new version. The error is a word.
    pub async fn install<R: Runtime>(&self, handle: &AppHandle<R>) -> Result<(), String> {
        let update = self.found.lock().await.clone();
        let update = update.ok_or_else(|| "no_update".to_owned())?;
        update
            .download_and_install(|_, _| {}, || {})
            .await
            .map_err(|_| "install".to_owned())?;
        handle.restart()
    }
}

#[cfg(test)]
mod tests {
    use std::future::pending;
    use std::time::Duration;

    use super::within;

    const LIMIT: Duration = Duration::from_millis(20);

    #[tokio::test]
    async fn a_check_answers_nothing_unless_it_finds_a_version_in_time() {
        assert_eq!(
            within(LIMIT, async { Ok::<_, ()>(Some("0.2.0")) }).await,
            Some("0.2.0")
        );
        assert_eq!(
            within(LIMIT, async { Ok::<Option<&str>, ()>(None) }).await,
            None
        );
        assert_eq!(
            within(LIMIT, async { Err::<Option<&str>, _>("offline") }).await,
            None
        );
        assert_eq!(
            within(LIMIT, pending::<Result<Option<&str>, ()>>()).await,
            None
        );
    }
}
