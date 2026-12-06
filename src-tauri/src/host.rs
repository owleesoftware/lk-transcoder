//! The real `Host`: free space through `fs4`, a `keepawake` guard that
//! keeps the system from idle sleep while a job runs (the display is left
//! alone), and the places a drive is looked for from (`roots.rs`).

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::mpsc::{Sender, channel};

use engine::host::Host;

pub struct SystemHost {
    /// To the thread that owns the guard.
    awake: Mutex<Sender<bool>>,
}

impl SystemHost {
    /// On Windows the guard holds the state of the thread that made it, so one
    /// thread of its own makes and drops it: a task of the engine can move
    /// between threads, and the guard would be left behind on the first.
    pub fn new() -> SystemHost {
        let (awake, wishes) = channel::<bool>();
        std::thread::Builder::new()
            .name("keep-awake".into())
            .spawn(move || {
                let mut guard = None;
                let mut warned = false;
                for on in wishes {
                    if !on {
                        guard = None;
                        continue;
                    }
                    if guard.is_some() {
                        continue;
                    }
                    match keepawake::Builder::default()
                        .idle(true)
                        .display(false)
                        .reason("a job is running")
                        .app_name("lightkeeper transcoder")
                        .app_reverse_domain("software.owlee.lightkeeper.transcoder")
                        .create()
                    {
                        Ok(awake) => guard = Some(awake),
                        // A locked-down system: the job runs anyway. Said once,
                        // without the system's words.
                        Err(_) if !warned => {
                            warned = true;
                            eprintln!(
                                "the system does not let the app keep it awake during a job."
                            );
                        }
                        Err(_) => {}
                    }
                }
            })
            .expect("a thread for the keep-awake guard");
        SystemHost {
            awake: Mutex::new(awake),
        }
    }
}

impl Default for SystemHost {
    fn default() -> Self {
        SystemHost::new()
    }
}

impl Host for SystemHost {
    fn free_space(&self, dir: &Path) -> std::io::Result<u64> {
        fs4::available_space(dir)
    }

    fn keep_awake(&self, on: bool) {
        let _ = self
            .awake
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .send(on);
    }

    fn drive_roots(&self) -> Vec<PathBuf> {
        crate::roots::system_roots()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn free_space_is_read() {
        let dir = std::env::temp_dir();
        assert!(SystemHost::new().free_space(&dir).unwrap() > 0);
    }
}
