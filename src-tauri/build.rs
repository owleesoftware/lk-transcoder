fn main() {
    // The context embeds the front end's build directory and refuses to
    // compile without it, so `cargo test` on a fresh clone needs the directory
    // to exist. `bun run build` fills it.
    std::fs::create_dir_all("../build").expect("create the front end's build directory");
    // The licences folder is a resource (`licences/` in tauri.conf.json),
    // which the build refuses when it is missing; `node scripts/licences.mjs`
    // fills it. The installer carries no tools: the app downloads them.
    std::fs::create_dir_all("licences").expect("create the licences folder");
    // Each command gets a permission of its own (`allow-connect` and so on),
    // so the window may call only those its capability grants.
    let manifest = tauri_build::AppManifest::new().commands(&[
        "view",
        "connect",
        "set_paused",
        "set_force_software",
        "set_limits",
        "fetch_tools",
        "cancel_fetch_tools",
        "set_tools_dirs",
        "set_scratch_dir",
        "retry_scratch",
        "choose_folder",
        "show_licences",
        "open_lightkeeper",
        "clear_cache",
        "check_in_again",
        "disconnect",
        "quit",
        "keep_working",
        "update_check",
        "update_install",
    ]);
    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(manifest))
        .expect("the Tauri build step");
}
