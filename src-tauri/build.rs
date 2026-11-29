fn main() {
    // The context embeds the front end's build directory and refuses to
    // compile without it, so `cargo test` on a fresh clone needs the directory
    // to exist. `bun run build` fills it.
    std::fs::create_dir_all("../build").expect("create the front end's build directory");
    tauri_build::build();
}
