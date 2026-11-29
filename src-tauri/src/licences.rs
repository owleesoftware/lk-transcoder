//! "Show licences": the installed `licences` folder opened in the system's
//! file manager. The folder is the one the installer put beside the app, in
//! the resource directory, which the app finds itself: the page names no
//! path, so the command can open nothing else.

use std::path::{Path, PathBuf};
use std::process::Command;

/// What opens a folder for the person: the system's file manager, or a fake.
pub trait Opener {
    fn open_folder(&self, dir: &Path) -> std::io::Result<()>;
}

/// The system's file manager: Explorer on Windows (`open` on a Mac and
/// `xdg-open` elsewhere, for development), started with the folder as its
/// one argument, never through a shell.
pub struct SystemOpener;

impl Opener for SystemOpener {
    fn open_folder(&self, dir: &Path) -> std::io::Result<()> {
        if cfg!(windows) {
            // Explorer is taken from the Windows folder, not looked for on the
            // path. It answers 1 even when it opened the folder, so only a
            // failure to start it counts.
            let windows = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
            Command::new(Path::new(&windows).join("explorer.exe"))
                .arg(dir)
                .spawn()
                .map(drop)
        } else {
            let program = if cfg!(target_os = "macos") {
                "open"
            } else {
                "xdg-open"
            };
            let status = Command::new(program).arg(dir).status()?;
            if status.success() {
                Ok(())
            } else {
                Err(std::io::Error::other(format!(
                    "{program} answered {status}"
                )))
            }
        }
    }
}

/// `licences` in the resource directory, without the `\\?\` prefix Windows
/// gives that directory where a drive's path does not need it (as `tools`).
pub fn licences_dir(resource_dir: &Path) -> PathBuf {
    dunce::simplified(resource_dir).join("licences")
}

/// Opens the licences folder beside the app; the error is the word `licences`.
pub fn show_licences(resource_dir: &Path, opener: &dyn Opener) -> Result<(), String> {
    let dir = licences_dir(resource_dir);
    if !dir.is_dir() {
        return Err("licences".into());
    }
    opener.open_folder(&dir).map_err(|_| "licences".to_string())
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;

    use super::{Opener, licences_dir, show_licences};

    /// Records the folders it is asked to open, and answers `fails`.
    #[derive(Default)]
    struct Fake {
        opened: Mutex<Vec<PathBuf>>,
        fails: bool,
    }

    impl Opener for Fake {
        fn open_folder(&self, dir: &Path) -> std::io::Result<()> {
            self.opened.lock().unwrap().push(dir.to_path_buf());
            if self.fails {
                Err(std::io::Error::other("no file manager"))
            } else {
                Ok(())
            }
        }
    }

    #[test]
    fn the_folder_beside_the_app_is_opened() {
        let resources = tempfile::tempdir().unwrap();
        std::fs::create_dir(resources.path().join("licences")).unwrap();
        let fake = Fake::default();
        assert_eq!(show_licences(resources.path(), &fake), Ok(()));
        assert_eq!(
            *fake.opened.lock().unwrap(),
            vec![resources.path().join("licences")]
        );
    }

    #[test]
    fn a_folder_that_is_not_there_is_not_opened() {
        let resources = tempfile::tempdir().unwrap();
        let fake = Fake::default();
        assert_eq!(
            show_licences(resources.path(), &fake),
            Err("licences".to_string())
        );
        assert!(fake.opened.lock().unwrap().is_empty());
    }

    #[test]
    fn a_file_manager_that_fails_is_an_error() {
        let resources = tempfile::tempdir().unwrap();
        std::fs::create_dir(resources.path().join("licences")).unwrap();
        let fake = Fake {
            fails: true,
            ..Fake::default()
        };
        assert_eq!(
            show_licences(resources.path(), &fake),
            Err("licences".to_string())
        );
    }

    #[test]
    fn the_folder_is_plain_where_it_can_be() {
        assert_eq!(
            licences_dir(Path::new("resources")),
            Path::new("resources").join("licences")
        );
        if cfg!(windows) {
            assert_eq!(
                licences_dir(Path::new(r"\\?\C:\Program Files\App")),
                Path::new(r"C:\Program Files\App\licences")
            );
        }
    }
}
