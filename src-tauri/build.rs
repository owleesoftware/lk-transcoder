fn main() {
    // The context embeds the front end's build directory and refuses to
    // compile without it, so `cargo test` on a fresh clone needs the directory
    // to exist. `bun run build` fills it.
    std::fs::create_dir_all("../build").expect("create the front end's build directory");
    // Each command gets a permission of its own (`allow-connect` and so on),
    // so the window may call only those its capability grants.
    let manifest = tauri_build::AppManifest::new().commands(&[
        "view",
        "connect",
        "set_paused",
        "clear_cache",
        "disconnect",
        "quit",
        "keep_working",
    ]);
    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(manifest))
        .expect("the Tauri build step");
}
