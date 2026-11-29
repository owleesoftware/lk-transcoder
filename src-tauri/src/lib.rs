//! The Tauri shell of Lightkeeper Transcoder: the window and what only the
//! desktop has. The work itself is in the `engine` crate; what the commands
//! do is in `app`, which has no Tauri type in it. This file is the thin layer
//! between the two: seven commands, the events, and the window's close.

pub mod app;
pub mod host;
pub mod store;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use engine::tools::Tools;
use tauri::{AppHandle, Emitter, Manager, RunEvent, State, WindowEvent};

use crate::app::{App, View};
use crate::host::SystemHost;
use crate::store::{CredentialStore, Keyring};

/// The app's context: its configuration and the front end's files. The macro
/// may be used once in a crate, so the tests take the context from here too.
fn context() -> tauri::Context {
    tauri::generate_context!()
}

/// Set once quitting has begun: a later close request changes nothing.
#[derive(Default)]
struct Quitting(AtomicBool);

/// When the question on close was raised, while it is unanswered.
#[derive(Default)]
struct Asked(Mutex<Option<Instant>>);

/// How long a raised question holds back another close request.
const QUESTION_HOLDS: Duration = Duration::from_secs(3);

#[derive(Debug, PartialEq, Eq)]
enum Close {
    Quit,
    /// Raise the question.
    Ask,
    /// The question is up: nothing more.
    Wait,
}

/// What a close request does. With no job in hand the app quits; with one the
/// screen asks. A request within 3 seconds of a question still unanswered
/// changes nothing; a later one quits, so a page that never answers cannot
/// keep the window open.
fn on_close(busy: bool, asked: Option<Instant>, now: Instant) -> Close {
    match asked {
        _ if !busy => Close::Quit,
        None => Close::Ask,
        Some(at) if now.saturating_duration_since(at) <= QUESTION_HOLDS => Close::Wait,
        Some(_) => Close::Quit,
    }
}

#[tauri::command]
fn view(app: State<'_, App>) -> View {
    app.view().borrow().clone()
}

#[tauri::command]
async fn connect(app: State<'_, App>, code: String) -> Result<(), String> {
    app.connect(&code).await
}

#[tauri::command]
fn set_paused(app: State<'_, App>, paused: bool) {
    app.set_paused(paused);
}

#[tauri::command]
async fn clear_cache(app: State<'_, App>) -> Result<u64, ()> {
    Ok(app.clear_cache().await)
}

#[tauri::command]
async fn disconnect(app: State<'_, App>) -> Result<(), ()> {
    app.disconnect().await;
    Ok(())
}

#[tauri::command]
fn quit(handle: AppHandle) {
    end(&handle);
}

/// The question on close was answered "Keep working".
#[tauri::command]
fn keep_working(asked: State<'_, Asked>) {
    *asked.0.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

/// Stops the engine, then ends the app.
fn end(handle: &AppHandle) {
    if handle.state::<Quitting>().0.swap(true, Ordering::SeqCst) {
        return;
    }
    let handle = handle.clone();
    tauri::async_runtime::spawn(async move {
        handle.state::<App>().quit().await;
        handle.exit(0);
    });
}

/// A close of the window, as `on_close` rules.
fn close_requested(handle: &AppHandle) {
    if handle.state::<Quitting>().0.load(Ordering::SeqCst) {
        return;
    }
    let busy = handle.state::<App>().busy();
    let state = handle.state::<Asked>();
    let mut asked = state.0.lock().unwrap_or_else(|e| e.into_inner());
    let now = Instant::now();
    match on_close(busy, *asked, now) {
        Close::Ask => {
            *asked = Some(now);
            let _ = handle.emit("close-asked", ());
        }
        Close::Wait => {}
        Close::Quit => {
            drop(asked);
            end(handle);
        }
    }
}

/// The tools beside the app in a release build; in a debug build those of
/// `LK_TRANSCODER_TOOLS`, or the ones on the path.
fn tools(handle: &AppHandle) -> tauri::Result<Tools> {
    if cfg!(debug_assertions) {
        Ok(Tools::from_env())
    } else {
        Ok(Tools::in_dir(&handle.path().resource_dir()?.join("tools")))
    }
}

/// Starts the app and runs until it quits.
pub fn run() {
    run_with(Arc::new(Keyring::new()));
}

/// The app with the key kept in `store`: the system's in the app, another
/// in a program that runs the window without touching that one.
#[doc(hidden)]
pub fn run_with(store: Arc<dyn CredentialStore>) {
    tauri::Builder::default()
        .manage(Quitting::default())
        .manage(Asked::default())
        .setup(|tauri_app| {
            let handle = tauri_app.handle().clone();
            let app = App::new(
                store,
                Arc::new(SystemHost::new()),
                tools(&handle)?,
                handle.path().app_local_data_dir()?,
                tauri_app.package_info().version.to_string(),
            );
            tauri_app.manage(app.clone());
            let mut views = app.view();
            let events = handle.clone();
            tauri::async_runtime::spawn(async move {
                while views.changed().await.is_ok() {
                    let view = views.borrow_and_update().clone();
                    let _ = events.emit("view", view);
                }
            });
            tauri::async_runtime::spawn(async move { app.start().await });
            Ok(())
        })
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                close_requested(window.app_handle());
            }
        })
        .invoke_handler(tauri::generate_handler![
            view,
            connect,
            set_paused,
            clear_cache,
            disconnect,
            quit,
            keep_working
        ])
        .build(context())
        .expect("the Tauri app failed to build")
        .run(|handle, event| {
            // Quitting from the system (Cmd+Q on a Mac) is a close too; the
            // app's own `exit(0)` passes.
            if let RunEvent::ExitRequested {
                code: None, api, ..
            } = event
            {
                api.prevent_exit();
                close_requested(handle);
            }
        });
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::{Close, on_close};

    #[test]
    fn a_close_quits_unless_a_job_is_in_hand() {
        let now = Instant::now();
        assert_eq!(on_close(false, None, now), Close::Quit);
        assert_eq!(on_close(false, Some(now), now), Close::Quit);
        assert_eq!(on_close(true, None, now), Close::Ask);
    }

    #[test]
    fn a_question_unanswered_for_three_seconds_never_traps_the_user() {
        let asked = Instant::now();
        let at = |ms| asked + Duration::from_millis(ms);
        // A second request while the question is fresh raises no second question.
        assert_eq!(on_close(true, Some(asked), at(0)), Close::Wait);
        assert_eq!(on_close(true, Some(asked), at(3_000)), Close::Wait);
        // Later, a page that never answered cannot hold the window open.
        assert_eq!(on_close(true, Some(asked), at(3_001)), Close::Quit);
    }

    #[test]
    fn builder_builds_its_context() {
        let context = super::context();
        let config = context.config();
        assert_eq!(
            config.product_name.as_deref(),
            Some("Lightkeeper Transcoder")
        );
        assert_eq!(config.identifier, "software.owlee.lightkeeper.transcoder");
        assert_eq!(config.version.as_deref(), Some(engine::VERSION));
    }
}
