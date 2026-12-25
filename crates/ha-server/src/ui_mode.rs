//! Runtime switch between the legacy WASM UI (`/v2/`) and the React UI (`/v3/`).
//!
//! During the coexistence window both bundles are served side by side; the persisted
//! `ui-mode.json` under the daemon data root decides which one `/` redirects to.

use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

/// Which UI bundle is currently selected for `/` and native shell entry points.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum UiVariant {
    #[default]
    Legacy,
    Next,
}

impl UiVariant {
    pub fn as_str(self) -> &'static str {
        match self {
            UiVariant::Legacy => "legacy",
            UiVariant::Next => "next",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            "legacy" => Some(UiVariant::Legacy),
            "next" => Some(UiVariant::Next),
            _ => None,
        }
    }
}

/// Which UI bundles actually exist under the configured UI root.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UiVariants {
    pub legacy: bool,
    pub next: bool,
}

pub fn ui_variants(ui_root: &Path) -> UiVariants {
    UiVariants {
        legacy: ui_root.join("v2/index.html").is_file(),
        next: ui_root.join("v3/index.html").is_file(),
    }
}

fn ui_mode_path(data_root: &Path) -> PathBuf {
    data_root.join("ui-mode.json")
}

#[derive(Debug, Serialize, Deserialize)]
struct UiModeRecord {
    mode: UiVariant,
}

/// Reads the persisted UI selection; missing or malformed state falls back to the legacy UI.
pub fn read_ui_mode(data_root: &Path) -> UiVariant {
    fs::read_to_string(ui_mode_path(data_root))
        .ok()
        .and_then(|raw| serde_json::from_str::<UiModeRecord>(&raw).ok())
        .map(|rec| rec.mode)
        .unwrap_or_default()
}

/// Persists the UI selection under `<data_root>/ui-mode.json` via a temp-file rename.
pub fn write_ui_mode(data_root: &Path, mode: UiVariant) -> Result<(), String> {
    fs::create_dir_all(data_root).map_err(|e| format!("create data root failed: {e}"))?;
    let path = ui_mode_path(data_root);
    let tmp = path.with_extension("json.tmp");
    let body = serde_json::to_string_pretty(&UiModeRecord { mode })
        .map_err(|e| format!("serialize ui mode failed: {e}"))?;
    fs::write(&tmp, body).map_err(|e| format!("write ui mode failed: {e}"))?;
    fs::rename(&tmp, &path).map_err(|e| format!("persist ui mode failed: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ui_mode_round_trips_and_defaults_to_legacy() {
        let dir =
            std::env::temp_dir().join(format!("ha-ui-mode-{}", uuid::Uuid::new_v4().simple()));
        assert_eq!(read_ui_mode(&dir), UiVariant::Legacy);
        write_ui_mode(&dir, UiVariant::Next).expect("persist next mode");
        assert_eq!(read_ui_mode(&dir), UiVariant::Next);
        write_ui_mode(&dir, UiVariant::Legacy).expect("persist legacy mode");
        assert_eq!(read_ui_mode(&dir), UiVariant::Legacy);
        fs::write(ui_mode_path(&dir), "{not json").expect("corrupt ui mode");
        assert_eq!(read_ui_mode(&dir), UiVariant::Legacy);
        fs::remove_dir_all(&dir).expect("cleanup ui mode dir");
    }

    #[test]
    fn ui_variants_reports_existing_bundles() {
        let dir =
            std::env::temp_dir().join(format!("ha-ui-variants-{}", uuid::Uuid::new_v4().simple()));
        assert_eq!(
            ui_variants(&dir),
            UiVariants {
                legacy: false,
                next: false
            }
        );
        fs::create_dir_all(dir.join("v2")).expect("create v2");
        fs::write(dir.join("v2/index.html"), "<html>legacy</html>").expect("write legacy");
        assert_eq!(
            ui_variants(&dir),
            UiVariants {
                legacy: true,
                next: false
            }
        );
        fs::create_dir_all(dir.join("v3")).expect("create v3");
        fs::write(dir.join("v3/index.html"), "<html>next</html>").expect("write next");
        assert_eq!(
            ui_variants(&dir),
            UiVariants {
                legacy: true,
                next: true
            }
        );
        fs::remove_dir_all(&dir).expect("cleanup ui variants dir");
    }
}
