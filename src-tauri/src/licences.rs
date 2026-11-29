//! "Show licences": the installed `licences` folder opened in the system's
//! file manager. The folder is the one the installer put beside the app, in
//! the resource directory, which the app finds itself: the page names no
//! path, so the command can open nothing else. The `Opener` here opens
//! Lightkeeper's address too (`lightkeeper`).

use std::path::{Path, PathBuf};
use std::process::Command;

/// What opens a folder or an address for the person: the system's file
/// manager and its handler of `https`, or a fake.
pub trait Opener {
    fn open_folder(&self, dir: &Path) -> std::io::Result<()>;
    fn open_address(&self, address: &str) -> std::io::Result<()>;
}

/// The system's file manager: Explorer on Windows (`open` on a Mac and
/// `xdg-open` elsewhere, for development), started with the folder as its
/// one argument, never through a shell; and its handler of an address.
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

    /// The system's handler of the address's scheme (the default browser for
    /// `https`): on Windows through the Shell's `ShellExecuteW`, which starts
    /// no shell and looks for no program on the path (`explorer.exe` with an
    /// address that has a query string is not reliable); `open` on a Mac and
    /// `xdg-open` elsewhere, for development.
    fn open_address(&self, address: &str) -> std::io::Result<()> {
        open_address(address)
    }
}

/// `open` on a Mac and `xdg-open` elsewhere, for development.
#[cfg(not(windows))]
fn open_address(address: &str) -> std::io::Result<()> {
    let program = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    let status = Command::new(program).arg(address).status()?;
    if status.success() {
        Ok(())
    } else {
        Err(std::io::Error::other(format!(
            "{program} answered {status}"
        )))
    }
}

/// `address` opened with the verb `open` by the handler Windows has for its
/// scheme. The answer is more than 32 when it was opened.
#[cfg(windows)]
fn open_address(address: &str) -> std::io::Result<()> {
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let verb = wide("open");
    let file = wide(address);
    // SAFETY: both strings end with a nul and outlive the call; the window,
    // the parameters and the directory are null, which the call takes as
    // none.
    let answer = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            verb.as_ptr(),
            file.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    if answer as usize > 32 {
        Ok(())
    } else {
        Err(std::io::Error::other(format!(
            "ShellExecuteW answered {}",
            answer as usize
        )))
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

        fn open_address(&self, _address: &str) -> std::io::Result<()> {
            unreachable!("the licences open no address")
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
