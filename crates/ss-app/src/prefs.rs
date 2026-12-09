//! UI preferences and the remote-control key (kept apart from the sharing `Config`, so changing them
//! never restarts networking), stored next to it as `screen-share.ui.json` (i.e. beside the
//! executable on Windows, under the user configuration directory on Linux).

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

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct UiPrefs {
    pub theme: ThemeChoice,
    /// Control key (lowercase hex): a viewer presenting it gets remote control without approval
    /// while nobody controls. Changed only by the sharer ("Refresh key").
    #[cfg(windows)]
    pub control_key: Option<String>,
    /// The window's close button hides the app to the tray instead of quitting.
    #[cfg(windows)]
    pub close_to_tray: bool,
    /// The "still running in the tray" notification was shown once.
    #[cfg(windows)]
    pub tray_hint_shown: bool,
}

impl Default for UiPrefs {
    fn default() -> Self {
        Self {
            theme: ThemeChoice::default(),
            #[cfg(windows)]
            control_key: None,
            #[cfg(windows)]
            close_to_tray: true,
            #[cfg(windows)]
            tray_hint_shown: false,
        }
    }
}

/// A new control key: 32 random bytes as lowercase hex ([`ss_protocol::CONTROL_KEY_HEX_LEN`] chars).
#[cfg(windows)]
pub fn new_control_key() -> anyhow::Result<String> {
    let mut b = [0u8; ss_protocol::CONTROL_KEY_HEX_LEN / 2];
    getrandom::fill(&mut b).map_err(|e| anyhow::anyhow!("no system randomness: {e}"))?;
    Ok(b.iter().map(|x| format!("{x:02x}")).collect())
}

impl UiPrefs {
    pub fn path_next_to(config_path: &Path) -> PathBuf {
        config_path.with_file_name("screen-share.ui.json")
    }

    pub fn load(path: &Path) -> Self {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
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
