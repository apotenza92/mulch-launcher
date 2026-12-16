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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum GameSort {
    #[default]
    LastPlayed,
    Name,
    NameDescending,
    Largest,
    Smallest,
    Launcher,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub game_sort: GameSort,
    pub theme: ThemeChoice,
    pub toolbar: crate::toolbar::Toolbar,
    /// A new user's library still needs the programs that look like games
    /// added: set on first run, cleared once they're added, so quitting
    /// before then tries again next time.
    pub add_found_games: bool,
    /// Pinned games (by id), in the order they were pinned: shown first and
    /// kept up to date while MulchLauncher runs.
    pub pinned: Vec<String>,
    /// Let the PC sleep while MulchLauncher runs. Off by default: MulchLauncher
    /// keeps the PC awake (the display can still turn off), so pinned games
    /// keep updating.
    pub allow_sleep: bool,
    /// Where the user last put the window. Kept in the data folder, so it
    /// stays the same when the app updates.
    pub window: Option<WindowPlace>,
}

/// The window's place and size in logical pixels (when not maximised), and
/// whether it is maximised.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct WindowPlace {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    #[serde(default)]
    pub maximized: bool,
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
