//! The Tauri shell of Lightkeeper Transcoder: the window and what only the
//! desktop has. The work itself is in the `engine` crate.

/// The app's context: its configuration and the front end's files. The macro
/// may be used once in a crate, so the tests take the context from here too.
fn context() -> tauri::Context {
    tauri::generate_context!()
}

/// Starts the app and runs until its last window closes.
pub fn run() {
    tauri::Builder::default()
        .run(context())
        .expect("the Tauri app failed to run");
}

#[cfg(test)]
mod tests {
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
