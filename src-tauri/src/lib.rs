//! The Tauri shell of Lightkeeper Transcoder: the window and what only the
//! desktop has. The work itself is in the `engine` crate; what the commands
//! do is in `app`, which has no Tauri type in it. This file is the thin layer
//! between the two: eighteen commands (`check_in_again`, after
//! `update_required`; `show_licences`, from `licences`;
//! `open_lightkeeper`, from `lightkeeper`; `choose_folder`, the system's
//! folder picker), the two of the update check (`update`), the events, and
//! the window's close.

pub mod app;
pub mod host;
pub mod licences;
pub mod lightkeeper;
pub mod store;
pub mod update;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use engine::settings::Limits;
use engine::tools::Tools;
use tauri::{
    AppHandle, Emitter, LogicalSize, Manager, RunEvent, State, WebviewWindow, WindowEvent,
};
use tauri_plugin_dialog::DialogExt;

use crate::app::{App, Downloads, ToolSource, View};
use crate::host::SystemHost;
use crate::licences::SystemOpener;
use crate::store::{CredentialStore, Keyring};
use crate::update::Updates;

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

/// Keeps the switch "Always encode in software"; the error is the word `settings`.
/// Async, so that the file is written off the window's thread.
#[tauri::command]
async fn set_force_software(app: State<'_, App>, on: bool) -> Result<(), String> {
    app.set_force_software(on)
}

/// Keeps the five limits of the device; the error is the word `limits` or
/// `settings`. Async, so that the file is written off the window's thread.
#[tauri::command]
async fn set_limits(app: State<'_, App>, limits: Limits) -> Result<(), String> {
    app.set_limits(limits)
}

/// Opens the licences folder beside the app in the file manager; the error is
/// the word `licences`. The page gives no path: the folder is the resource
/// directory's. Async, so that the file manager is started off the window's
/// thread.
#[tauri::command]
async fn show_licences(handle: AppHandle) -> Result<(), String> {
    let resources = handle
        .path()
        .resource_dir()
        .map_err(|_| "licences".to_string())?;
    licences::show_licences(&resources, &SystemOpener)
}

/// Opens Lightkeeper's web client in the browser where a transcoder is added;
/// the error is the word `browser`. The page gives no address: it is the
/// product's public site, a constant. Async, so that the browser is started
/// off the window's thread.
#[tauri::command]
async fn open_lightkeeper() -> Result<(), String> {
    lightkeeper::open_lightkeeper(&SystemOpener)
}

/// Downloads the tools; returns when the download has ended (its progress
/// is in the view). The error is the word `job`: a job is in hand.
#[tauri::command]
async fn fetch_tools(app: State<'_, App>) -> Result<(), String> {
    app.fetch_tools().await
}

#[tauri::command]
fn cancel_fetch_tools(app: State<'_, App>) {
    app.cancel_fetch_tools();
}

/// Keeps the folders of one's own copy of the tools (`null` or empty is the
/// app's download); the error is the word `folder`, `settings` or `job`.
#[tauri::command]
async fn set_tools_dirs(
    app: State<'_, App>,
    ffmpeg_dir: Option<String>,
    vips_dir: Option<String>,
) -> Result<(), String> {
    app.set_tools_dirs(ffmpeg_dir, vips_dir).await
}

/// Keeps the scratch folder (`null` or empty is the app's own data folder);
/// the error is the word `folder`, `job`, `unusable` or `settings`.
#[tauri::command]
async fn set_scratch_dir(app: State<'_, App>, dir: Option<String>) -> Result<(), String> {
    app.set_scratch_dir(dir).await
}

/// Tries the scratch folder kept again; the error is the word `unusable`.
#[tauri::command]
async fn retry_scratch(app: State<'_, App>) -> Result<(), String> {
    app.retry_scratch().await
}

/// The system's folder picker, over the window: the folder chosen, or
/// `null`. The page gives no path; it saves the answer through
/// `set_tools_dirs` or `set_scratch_dir`.
#[tauri::command]
async fn choose_folder(handle: AppHandle) -> Result<Option<String>, ()> {
    let (chosen, answer) = tokio::sync::oneshot::channel();
    let mut picker = handle.dialog().file();
    if let Some(window) = handle.get_webview_window("main") {
        picker = picker.set_parent(&window);
    }
    picker.pick_folder(move |folder| {
        let _ = chosen.send(folder);
    });
    let folder = answer.await.ok().flatten();
    Ok(folder
        .and_then(|folder| folder.into_path().ok())
        .map(|path| path.to_string_lossy().into_owned()))
}

#[tauri::command]
async fn clear_cache(app: State<'_, App>) -> Result<u64, ()> {
    Ok(app.clear_cache().await)
}

/// One check-in more after `update_required`: the word of what it found
/// (`working`, `update_required`, `unreachable` or `unauthorized`).
#[tauri::command]
async fn check_in_again(app: State<'_, App>) -> Result<String, ()> {
    Ok(app.check_in_again().await)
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

/// The newer version, or nothing (nothing newer, or no answer within 10
/// seconds, or a debug build). The first check of the run is kept; `again`
/// checks anew: "check for updates" on Work, or Update required after the
/// server's `update_required`.
#[tauri::command]
async fn update_check(
    handle: AppHandle,
    updates: State<'_, Updates>,
    again: bool,
) -> Result<Option<String>, ()> {
    Ok(updates.check(&handle, again).await)
}

/// Installs the newer version and restarts on it. The job in hand is
/// cancelled and the engine stopped first, as a quit does, so that no tool
/// is left running when the installer ends the app; when the download or the
/// install fails, the engine that ran starts again.
#[tauri::command]
async fn update_install(
    handle: AppHandle,
    updates: State<'_, Updates>,
    app: State<'_, App>,
) -> Result<(), String> {
    let was_running = app.stop_for_update().await;
    let installed = updates.install(&handle).await;
    if installed.is_err() && was_running {
        app.go_on_after_update().await;
    }
    installed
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

/// Where the engine's tools come from. A release build always takes the
/// toolbox's, behind the gate: the installer carries no tools, and the app
/// downloads them. A debug build takes those of `LK_TRANSCODER_TOOLS`, or the
/// ones on the path, with no gate, unless `LK_TRANSCODER_TOOLS_GATE` is set:
/// then the toolbox's, as a person meets them.
fn tools() -> ToolSource {
    let gate = std::env::var_os("LK_TRANSCODER_TOOLS_GATE");
    if behind_the_gate(cfg!(debug_assertions), gate.as_deref()) {
        ToolSource::Toolbox(Arc::new(Downloads))
    } else {
        Tools::from_env().into()
    }
}

/// Whether the tools come from the toolbox, behind the gate: always in a
/// release build, and in a debug build when `gate` is set and not empty.
fn behind_the_gate(debug: bool, gate: Option<&std::ffi::OsStr>) -> bool {
    !debug || gate.is_some_and(|v| !v.is_empty())
}

/// Shows the main window and brings it to the front.
fn focus(handle: &AppHandle) {
    if let Some(window) = handle.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
}

/// The size the window had at its start before 0.2.2, the least it starts
/// at where the screen has the room, and the size `tauri.conf.json` gives
/// it while no screen has answered.
const FIRST_SMALLEST: (f64, f64) = (720.0, 560.0);
/// The most it starts at, however large the screen: the screens are one
/// column, and a wider window only adds ground around it.
const FIRST_LARGEST: (f64, f64) = (1440.0, 1000.0);
/// The shares of the screen it starts at: the size Seb drew the window to
/// on a 4K screen scaled to 175% (2026-11-30).
const FIRST_SHARE: (f64, f64) = (0.6, 0.78);

/// The size the window starts at on a screen whose work area (what the
/// taskbar leaves) is `area`, both in the pixels the system scales.
fn first_size(area: (f64, f64)) -> (f64, f64) {
    let side = |area: f64, share: f64, smallest: f64, largest: f64| {
        (area * share).round().clamp(smallest, largest).min(area)
    };
    (
        side(area.0, FIRST_SHARE.0, FIRST_SMALLEST.0, FIRST_LARGEST.0),
        side(area.1, FIRST_SHARE.1, FIRST_SMALLEST.1, FIRST_LARGEST.1),
    )
}

/// Sizes the main window for its screen, centres it there and shows it.
/// The window is made hidden (`visible` in `tauri.conf.json`), so that it
/// is never seen at another size first; it is shown whatever the screen
/// answers, at the configuration's size when it answers nothing. The size
/// is not remembered: every start is sized anew.
fn place(window: &WebviewWindow) {
    if let Ok(Some(screen)) = window.current_monitor() {
        let scale = screen.scale_factor();
        let area = screen.work_area().size;
        let (width, height) = first_size((
            f64::from(area.width) / scale,
            f64::from(area.height) / scale,
        ));
        let _ = window.set_size(LogicalSize::new(width, height));
        let _ = window.center();
    }
    let _ = window.show();
}

/// Starts the app and runs until it quits.
pub fn run() {
    run_with(Arc::new(Keyring::new()));
}

/// The app with the key kept in `store`.
fn run_with(store: Arc<dyn CredentialStore>) {
    tauri::Builder::default()
        // First, as the plugin asks: a second launch brings this window to
        // the front and ends, so two copies never work on one data folder
        // with one key (the engine's lock of that folder is the second guard).
        .plugin(tauri_plugin_single_instance::init(|handle, _args, _cwd| {
            focus(handle);
        }))
        .plugin(tauri_plugin_updater::Builder::new().build())
        // Only for `choose_folder`, from Rust: the window is granted none of
        // the plugin's own commands.
        .plugin(tauri_plugin_dialog::init())
        .manage(Quitting::default())
        .manage(Asked::default())
        .manage(Updates::default())
        .setup(|tauri_app| {
            // First: nothing below may leave the window hidden.
            if let Some(window) = tauri_app.get_webview_window("main") {
                place(&window);
            }
            let handle = tauri_app.handle().clone();
            let app = App::new(
                store,
                Arc::new(SystemHost::new()),
                tools(),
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
            // The engine starts only once the check has found nothing newer,
            // so an old version never checks in.
            tauri::async_runtime::spawn(async move {
                let newer = handle.state::<Updates>().check(&handle, false).await;
                if newer.is_none() {
                    app.start().await;
                }
            });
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
            set_force_software,
            set_limits,
            fetch_tools,
            cancel_fetch_tools,
            set_tools_dirs,
            set_scratch_dir,
            retry_scratch,
            choose_folder,
            show_licences,
            open_lightkeeper,
            clear_cache,
            check_in_again,
            disconnect,
            quit,
            keep_working,
            update_check,
            update_install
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

    use super::{Close, first_size, on_close};

    /// The window starts at a share of its screen: about six tenths of the
    /// width and nearly four fifths of the height of what the taskbar
    /// leaves, in the pixels the system scales.
    #[test]
    fn the_window_starts_at_a_share_of_its_screen() {
        // A 4K screen scaled to 175%, as Seb drew the window on his.
        assert_eq!(first_size((2194.0, 1194.0)), (1316.0, 931.0));
        // Full HD, not scaled.
        assert_eq!(first_size((1920.0, 1040.0)), (1152.0, 811.0));
        // A small laptop.
        assert_eq!(first_size((1366.0, 728.0)), (820.0, 568.0));
        // Never under the size it had before, where the screen has the room.
        assert_eq!(first_size((1024.0, 728.0)), (720.0, 568.0));
        assert_eq!(first_size((800.0, 600.0)), (720.0, 560.0));
        // Never over the screen.
        assert_eq!(first_size((640.0, 440.0)), (640.0, 440.0));
        // Nor ever larger on a very large one.
        assert_eq!(first_size((3440.0, 1400.0)), (1440.0, 1000.0));
    }

    /// The window is made hidden, at the size it has when no screen
    /// answers; `place` sizes it for its screen and shows it.
    #[test]
    fn the_window_is_made_hidden_and_shown_once_sized() {
        let file: serde_json::Value =
            serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        let window = &file["app"]["windows"][0];
        assert_eq!(window["visible"], false);
        assert_eq!(window["width"], 720);
        assert_eq!(window["height"], 560);
    }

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
    fn a_release_build_is_always_behind_the_gate() {
        use std::ffi::OsStr;

        use super::behind_the_gate;

        // A release build takes its tools from the toolbox, whatever is set.
        assert!(behind_the_gate(false, None));
        assert!(behind_the_gate(false, Some(OsStr::new(""))));
        // A debug build only when asked to.
        assert!(!behind_the_gate(true, None));
        assert!(!behind_the_gate(true, Some(OsStr::new(""))));
        assert!(behind_the_gate(true, Some(OsStr::new("1"))));
    }

    /// The window is granted each command `build.rs` lists, once, and the
    /// listening to events, and nothing else: no grant to a command that does
    /// not exist, and no plugin's own permission (the folder picker and the
    /// browser are opened from Rust).
    #[test]
    fn the_capability_grants_the_commands_only() {
        let file: serde_json::Value =
            serde_json::from_str(include_str!("../capabilities/default.json")).unwrap();
        let mut granted: Vec<String> = file["permissions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p.as_str().unwrap().to_owned())
            .collect();
        granted.sort();

        // The commands of `build.rs`: the quoted names in its `.commands(&[...])`.
        let build = include_str!("../build.rs");
        let list = build
            .split_once(".commands(&[")
            .and_then(|(_, rest)| rest.split_once("])"))
            .map(|(list, _)| list)
            .expect("build.rs lists the commands");
        let mut expected: Vec<String> = list
            .split('"')
            .skip(1)
            .step_by(2)
            .map(|command| format!("allow-{}", command.replace('_', "-")))
            .chain([
                "core:event:allow-listen".into(),
                "core:event:allow-unlisten".into(),
            ])
            .collect();
        expected.sort();
        assert!(expected.contains(&"allow-open-lightkeeper".to_string()));
        assert_eq!(granted, expected);
    }

    #[test]
    fn builder_builds_its_context() {
        let context = super::context();
        let config = context.config();
        assert_eq!(
            config.product_name.as_deref(),
            Some("lightkeeper transcoder")
        );
        assert_eq!(config.identifier, "software.owlee.lightkeeper.transcoder");
        assert_eq!(config.version.as_deref(), Some(engine::VERSION));
        let updater = &config.plugins.0["updater"];
        assert_eq!(
            updater["endpoints"],
            serde_json::json!([
                "https://github.com/owleesoftware/lk-transcoder/releases/latest/download/latest.json"
            ])
        );
        assert_eq!(updater["windows"]["installMode"], "passive");
        assert_eq!(updater["requireSignedVersion"], true);
        // The installer's metadata names the copyright holder and the licence.
        // The context keeps only some of the bundle's keys (the publisher and
        // the copyright are left out), so they are read from the file the
        // bundler reads.
        let file: serde_json::Value =
            serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        let bundle = &file["bundle"];
        assert_eq!(bundle["publisher"], "Owlee Software Ltd");
        assert_eq!(bundle["copyright"], "Copyright (C) 2026 Owlee Software Ltd");
        assert_eq!(bundle["license"], "GPL-3.0-or-later");
        // No licence page: its words ask the user to accept the licence,
        // which the GPL does not ask; the licence is installed instead.
        assert!(bundle.get("licenseFile").is_none());
        // The installer carries the licences folder and no tools: the app
        // downloads them.
        assert_eq!(
            bundle["resources"],
            serde_json::json!({ "licences/": "licences/" })
        );
        assert_eq!(config.bundle.license.as_deref(), Some("GPL-3.0-or-later"));
    }
}
