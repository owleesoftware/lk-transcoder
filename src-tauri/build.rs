fn main() {
    // The context embeds the front end's build directory and refuses to
    // compile without it, so `cargo test` on a fresh clone needs the directory
    // to exist. `bun run build` fills it.
    std::fs::create_dir_all("../build").expect("create the front end's build directory");
    // The bundled tools and the licences are resources (`tools/ffmpeg/`,
    // `tools/vips/` and `licences/` in tauri.conf.json), which the build
    // refuses when a directory is missing. `node scripts/fetch-tools.mjs`
    // fills the first two and `node scripts/licences.mjs` the third; a debug
    // build uses the tools on the path instead.
    for dir in ["tools/ffmpeg", "tools/vips", "licences"] {
        std::fs::create_dir_all(dir).expect("create a directory of the resources");
    }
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
        "choose_folder",
        "show_licences",
        "clear_cache",
        "disconnect",
        "quit",
        "keep_working",
        "update_check",
        "update_install",
    ]);
    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(manifest))
        .expect("the Tauri build step");
}
