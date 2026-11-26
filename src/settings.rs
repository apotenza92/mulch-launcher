//! The few things MulchLauncher remembers, in `settings.json` in its data folder.

use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;

/// Light, dark, or following Windows' setting.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemeChoice {
    #[default]
    System,
    Light,
    Dark,
}

impl ThemeChoice {
    /// The next choice when the theme button is clicked.
    pub fn next(self) -> Self {
        match self {
            Self::System => Self::Light,
            Self::Light => Self::Dark,
            Self::Dark => Self::System,
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub theme: ThemeChoice,
    /// A new user's library still needs the programs that look like games
    /// added: set on first run, cleared once they're added, so quitting
    /// before then tries again next time.
    pub add_found_games: bool,
    /// Pinned games (by id), in the order they were pinned: shown first and
    /// kept up to date while MulchLauncher runs.
    pub pinned: Vec<String>,
    /// Do not ask the Microsoft Store to update pinned Xbox games now. The
    /// Store accepted the call from a desktop app in a test on 2026-11-26.
    /// If it refuses ("access denied"), MulchLauncher stops asking by itself.
    pub skip_store_updates: bool,
}

fn path() -> Option<PathBuf> {
    mulch_core::paths::data_dir().map(|d| d.join("settings.json"))
}

impl Settings {
    pub fn load() -> Self {
        path()
            .and_then(|p| fs::read_to_string(p).ok())
            .and_then(|text| serde_json::from_str(text.trim_start_matches('\u{feff}')).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) {
        let Some(path) = path() else { return };
        if let Some(dir) = path.parent() {
            let _ = fs::create_dir_all(dir);
        }
        if let Ok(text) = serde_json::to_string_pretty(self) {
            let _ = fs::write(path, text);
        }
    }
}
