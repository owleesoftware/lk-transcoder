//! The app's own settings, kept in `<data_dir>/settings.json` as
//! `{"forceSoftware": bool}`. Nothing secret is ever kept there: the key is
//! in the system's credential store.

use std::path::Path;

use serde::{Deserialize, Serialize};

const FILE: &str = "settings.json";
/// Written whole first, then renamed over `FILE`.
const NEW_FILE: &str = "settings.json.new";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    /// Always encode a video in software, even with a GPU encoder found.
    pub force_software: bool,
}

/// The settings kept in `data_dir`. A missing file, one that cannot be read
/// or one that is not the settings' JSON is the default; the file is left as
/// it is.
pub fn load(data_dir: &Path) -> Settings {
    std::fs::read(data_dir.join(FILE))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
        // serde would also take a list of the fields' values.
        .filter(serde_json::Value::is_object)
        .and_then(|value| serde_json::from_value(value).ok())
        .unwrap_or_default()
}

/// Keeps `settings` in `data_dir`, made if missing: written to a file of its
/// own and renamed over the kept one, so a crash never leaves half a file.
pub fn save(data_dir: &Path, settings: &Settings) -> std::io::Result<()> {
    std::fs::create_dir_all(data_dir)?;
    let json = serde_json::to_vec(settings).map_err(std::io::Error::other)?;
    let new = data_dir.join(NEW_FILE);
    let written = (|| {
        let mut file = std::fs::File::create(&new)?;
        std::io::Write::write_all(&mut file, &json)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&new, data_dir.join(FILE))
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&new);
    }
    written
}
