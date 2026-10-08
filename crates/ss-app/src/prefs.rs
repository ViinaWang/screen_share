//! UI-only preferences (kept apart from the sharing `Config`), stored next to it as
//! `screen-share.ui.json` (i.e. beside the executable).

use std::path::{Path, PathBuf};

use gpui_kit::component::ThemeMode;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ThemeChoice {
    /// Default. The app never follows the Windows light/dark setting; only the toggle changes it.
    #[default]
    Dark,
    Light,
}

impl ThemeChoice {
    pub fn mode(self) -> ThemeMode {
        match self {
            ThemeChoice::Dark => ThemeMode::Dark,
            ThemeChoice::Light => ThemeMode::Light,
        }
    }

    pub fn toggled(self) -> Self {
        match self {
            ThemeChoice::Dark => ThemeChoice::Light,
            ThemeChoice::Light => ThemeChoice::Dark,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct UiPrefs {
    pub theme: ThemeChoice,
}

impl UiPrefs {
    pub fn path_next_to(config_path: &Path) -> PathBuf {
        config_path.with_file_name("screen-share.ui.json")
    }

    pub fn load(path: &Path) -> Self {
        std::fs::read_to_string(path).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
    }

    pub fn save(&self, path: &Path) {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Err(e) = std::fs::write(path, serde_json::to_string_pretty(self).unwrap_or_default()) {
            tracing::warn!("could not save {}: {e}", path.display());
        }
    }
}
