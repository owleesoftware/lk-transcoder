//! What this PC has processed, kept in `<data_dir>/stats.json` as
//! `{"images": {"count", "originalBytes", "variantBytes"}, "videos": {...}}`:
//! for each kind, how many jobs ended done, the bytes of their originals and
//! the bytes of the variants sent. Only in the app: never in the scratch
//! root, never sent to the server. No limit, no reset.

use std::path::Path;

use serde::Serialize;
use serde_json::{Map, Value};

const FILE: &str = "stats.json";
/// Written whole first, then renamed over `FILE`.
const NEW_FILE: &str = "stats.json.new";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Stats {
    pub images: Counts,
    pub videos: Counts,
}

/// The jobs of one kind that ended done.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Counts {
    pub count: u64,
    /// The bytes of the originals the jobs were made from.
    pub original_bytes: u64,
    /// The bytes of the variants sent.
    pub variant_bytes: u64,
}

impl Counts {
    /// One job more, of an original of `original` bytes and a variant of
    /// `variant`. Each sum stops at the largest number: nothing overflows.
    pub fn add(&mut self, original: u64, variant: u64) {
        self.count = self.count.saturating_add(1);
        self.original_bytes = self.original_bytes.saturating_add(original);
        self.variant_bytes = self.variant_bytes.saturating_add(variant);
    }
}

/// The counters kept in `data_dir`. A missing file, one that cannot be read
/// or one that is not a JSON object is all zeros. Each number is read on its
/// own: one that is missing or is not a whole number of at least 0 is 0.
pub fn load(data_dir: &Path) -> Stats {
    let Some(Value::Object(kept)) = std::fs::read(data_dir.join(FILE))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
    else {
        return Stats::default();
    };
    Stats {
        images: counts(&kept, "images"),
        videos: counts(&kept, "videos"),
    }
}

/// The counts kept under `key`: zeros when it is not an object.
fn counts(kept: &Map<String, Value>, key: &str) -> Counts {
    let Some(Value::Object(counts)) = kept.get(key) else {
        return Counts::default();
    };
    let number = |key: &str| counts.get(key).and_then(Value::as_u64).unwrap_or(0);
    Counts {
        count: number("count"),
        original_bytes: number("originalBytes"),
        variant_bytes: number("variantBytes"),
    }
}

/// Keeps `stats` in `data_dir`, made if missing: written to a file of its
/// own and renamed over the kept one, so a crash never leaves half a file.
pub fn save(data_dir: &Path, stats: &Stats) -> std::io::Result<()> {
    std::fs::create_dir_all(data_dir)?;
    let json = serde_json::to_vec(stats).map_err(std::io::Error::other)?;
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

#[cfg(test)]
mod tests {
    use super::*;

    fn some() -> Stats {
        Stats {
            images: Counts {
                count: 1204,
                original_bytes: 3_200_000_000,
                variant_bytes: 410_000_000,
            },
            videos: Counts {
                count: 1,
                original_bytes: 52_000_000,
                variant_bytes: 9_000_000,
            },
        }
    }

    #[test]
    fn a_round_trip_keeps_every_number() {
        let dir = tempfile::tempdir().unwrap();
        save(dir.path(), &some()).unwrap();
        assert_eq!(load(dir.path()), some());
        let kept: Value =
            serde_json::from_slice(&std::fs::read(dir.path().join("stats.json")).unwrap()).unwrap();
        assert_eq!(
            kept,
            serde_json::json!({
                "images": { "count": 1204, "originalBytes": 3_200_000_000u64, "variantBytes": 410_000_000 },
                "videos": { "count": 1, "originalBytes": 52_000_000, "variantBytes": 9_000_000 },
            })
        );
        assert!(!dir.path().join("stats.json.new").exists());
    }

    #[test]
    fn a_save_makes_the_folder_and_replaces_what_was_kept() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("not yet");
        save(&data, &Stats::default()).unwrap();
        save(&data, &some()).unwrap();
        assert_eq!(load(&data), some());
    }

    #[test]
    fn a_missing_unreadable_or_non_object_file_is_zeros() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(load(dir.path()), Stats::default());
        let file = dir.path().join("stats.json");
        for text in ["", "{", "not json", "[1, 2]", "42", "null", "\"images\""] {
            std::fs::write(&file, text).unwrap();
            assert_eq!(load(dir.path()), Stats::default(), "{text:?}");
        }
        // A folder in the file's place cannot be read.
        std::fs::remove_file(&file).unwrap();
        std::fs::create_dir(&file).unwrap();
        assert_eq!(load(dir.path()), Stats::default());
    }

    #[test]
    fn a_bad_number_is_zero_for_that_number_alone() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("stats.json");
        std::fs::write(
            &file,
            r#"{
                "images": { "count": -1, "originalBytes": 2.5, "variantBytes": 7 },
                "videos": { "count": "3", "originalBytes": 1e40, "variantBytes": 9 }
            }"#,
        )
        .unwrap();
        assert_eq!(
            load(dir.path()),
            Stats {
                images: Counts {
                    count: 0,
                    original_bytes: 0,
                    variant_bytes: 7,
                },
                videos: Counts {
                    count: 0,
                    original_bytes: 0,
                    variant_bytes: 9,
                },
            }
        );
        // A kind that is not an object, or missing, is zeros; the other is read.
        std::fs::write(&file, r#"{ "images": 5, "videos": { "count": 2 } }"#).unwrap();
        assert_eq!(
            load(dir.path()),
            Stats {
                images: Counts::default(),
                videos: Counts {
                    count: 2,
                    ..Counts::default()
                },
            }
        );
    }

    #[test]
    fn the_sums_stop_at_the_largest_number() {
        let mut counts = Counts {
            count: u64::MAX - 1,
            original_bytes: u64::MAX - 10,
            variant_bytes: 5,
        };
        counts.add(100, 20);
        assert_eq!(
            counts,
            Counts {
                count: u64::MAX,
                original_bytes: u64::MAX,
                variant_bytes: 25,
            }
        );
        counts.add(1, u64::MAX);
        assert_eq!(
            counts,
            Counts {
                count: u64::MAX,
                original_bytes: u64::MAX,
                variant_bytes: u64::MAX,
            }
        );
    }
}
