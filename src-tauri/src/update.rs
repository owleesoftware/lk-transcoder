//! The forced update. At startup a release build asks the latest release on
//! GitHub whether a newer version is out; while one is, the engine is never
//! started, so an old version never checks in. The page asks again in two
//! ways. Each time "check for updates" is pressed on Work: a newer version
//! found then is only offered, and the app works on until it is installed.
//! And once the server answers a check-in `update_required`: the page asks
//! by itself once, then each time "check again" is pressed on Update
//! required, and the app takes no work until it is installed (or the server
//! takes a check-in again). A debug build never asks.

use std::future::Future;
use std::time::Duration;

use tauri::{AppHandle, Runtime};
use tauri_plugin_updater::{Update, UpdaterExt};
use tokio::sync::Mutex;

/// How long the check may take before the app goes on without it.
pub const CHECK_LIMIT: Duration = Duration::from_secs(10);

/// What `check` answers within `limit`: nothing for an error, or for no answer in time.
pub async fn within<T, E>(
    limit: Duration,
    check: impl Future<Output = Result<Option<T>, E>>,
) -> Option<T> {
    tokio::time::timeout(limit, check).await.ok()?.ok()?
}

/// The answer of the last look, kept: `None` until a look has answered.
pub struct Latest<T> {
    kept: Mutex<Option<Option<T>>>,
}

impl<T> Default for Latest<T> {
    fn default() -> Self {
        Latest {
            kept: Mutex::new(None),
        }
    }
}

impl<T: Clone> Latest<T> {
    /// The kept answer; `look` is made when there is none yet or `again` is
    /// asked, and its answer replaces the kept one. The lock is held across
    /// the look, so two callers at once share one look.
    pub async fn get<F: Future<Output = Option<T>>>(
        &self,
        again: bool,
        look: impl FnOnce() -> F,
    ) -> Option<T> {
        let mut kept = self.kept.lock().await;
        if again || kept.is_none() {
            *kept = Some(look().await);
        }
        kept.clone().flatten()
    }

    /// The answer kept, without a look.
    pub async fn kept(&self) -> Option<T> {
        self.kept.lock().await.clone().flatten()
    }
}

/// The checks of this run and the update the last one found.
#[derive(Default)]
pub struct Updates {
    latest: Latest<Update>,
}

impl Updates {
    /// The newer version, or nothing. The first call checks and a later one
    /// answers the same, unless `again` asks for a new check, whose answer
    /// then replaces it.
    pub async fn check<R: Runtime>(&self, handle: &AppHandle<R>, again: bool) -> Option<String> {
        if cfg!(debug_assertions) {
            return None;
        }
        let update = self
            .latest
            .get(again, || {
                within(CHECK_LIMIT, async {
                    match handle.updater() {
                        Ok(updater) => updater.check().await,
                        Err(error) => Err(error),
                    }
                })
            })
            .await?;
        Some(update.version)
    }

    /// Downloads the update the last check found, checks its signature,
    /// installs it and restarts. On Windows the installer ends the app itself,
    /// in `passive` mode, and starts the new version. The error is a word.
    pub async fn install<R: Runtime>(&self, handle: &AppHandle<R>) -> Result<(), String> {
        let update = self.latest.kept().await;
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

    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::{Latest, within};

    const LIMIT: Duration = Duration::from_millis(20);

    /// A look that counts itself and answers `answer`.
    fn counted<'a>(
        looks: &'a AtomicUsize,
        answer: Option<&'static str>,
    ) -> impl FnOnce() -> std::future::Ready<Option<&'static str>> + 'a {
        move || {
            looks.fetch_add(1, Ordering::SeqCst);
            std::future::ready(answer)
        }
    }

    #[tokio::test]
    async fn a_first_look_is_kept() {
        for answer in [Some("0.2.1"), None] {
            let latest = Latest::default();
            let looks = AtomicUsize::new(0);
            assert_eq!(latest.get(false, counted(&looks, answer)).await, answer);
            assert_eq!(
                latest.get(false, counted(&looks, Some("9.9.9"))).await,
                answer
            );
            assert_eq!(looks.load(Ordering::SeqCst), 1);
            assert_eq!(latest.kept().await, answer);
        }
    }

    #[tokio::test]
    async fn again_looks_anew_and_replaces_the_answer() {
        let latest = Latest::default();
        let looks = AtomicUsize::new(0);
        assert_eq!(latest.get(false, counted(&looks, None)).await, None);
        assert_eq!(
            latest.get(true, counted(&looks, Some("0.2.1"))).await,
            Some("0.2.1")
        );
        assert_eq!(looks.load(Ordering::SeqCst), 2);
        assert_eq!(latest.kept().await, Some("0.2.1"));
        assert_eq!(
            latest.get(false, counted(&looks, None)).await,
            Some("0.2.1")
        );
        assert_eq!(looks.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn two_callers_share_one_look() {
        let latest = Arc::new(Latest::default());
        let looks = Arc::new(AtomicUsize::new(0));
        let (release, released) = tokio::sync::oneshot::channel::<()>();
        let first = tokio::spawn({
            let (latest, looks) = (latest.clone(), looks.clone());
            async move {
                latest
                    .get(false, || async move {
                        looks.fetch_add(1, Ordering::SeqCst);
                        let _ = released.await;
                        Some("0.2.1")
                    })
                    .await
            }
        });
        // The first holds the lock across its look; the second waits for it.
        tokio::time::sleep(Duration::from_millis(50)).await;
        let second = tokio::spawn({
            let (latest, looks) = (latest.clone(), looks.clone());
            async move {
                latest
                    .get(false, || async move {
                        looks.fetch_add(1, Ordering::SeqCst);
                        None
                    })
                    .await
            }
        });
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(!second.is_finished());
        let _ = release.send(());
        assert_eq!(first.await.unwrap(), Some("0.2.1"));
        assert_eq!(second.await.unwrap(), Some("0.2.1"));
        assert_eq!(looks.load(Ordering::SeqCst), 1);
    }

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
