//! The engine of Lightkeeper Transcoder. It never depends on Tauri or on
//! anything of Windows alone.

pub mod api;
pub mod cache;
pub mod code;
pub mod download;
pub mod engine;
pub mod error;
pub mod host;
pub mod image;
pub mod job;
pub mod settings;
pub mod size;
pub mod stats;
pub mod toolbox;
pub mod tools;
pub mod upload;
pub mod video;

/// The version of the app, the package version of this workspace.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[cfg(test)]
mod tests {
    use super::VERSION;

    #[test]
    fn version_is_the_package_version() {
        assert_eq!(VERSION, env!("CARGO_PKG_VERSION"));
        assert_eq!(VERSION.split('.').count(), 3, "a version has three parts");
    }
}
