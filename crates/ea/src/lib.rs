//! EA app. Its own lists of installed games are encrypted, so the games
//! come from what its installer writes for each game:
//!
//! - an "Installed apps" entry (the Uninstall registry) whose uninstall
//!   command runs `Cleanup.exe` in `Common Files\EAInstaller`, and
//! - `__Installer\installerdata.xml` in the game's folder, with the game's
//!   EA content id (also the name of its license file).
//!
//! A game that another store installed (a Steam copy of EA SPORTS FC, say)
//! has no such entry: its tile comes from that store.
//!
//! The status of a game (see [`updates`]) comes from the EA app's log, by
//! install folder, as in the log each game line holds its `installPath`.

use mulch_core::registry::{self, UninstallEntry};
use mulch_core::{Action, Game, Launcher, Library, Platform, ScanContext};
use std::path::{Path, PathBuf};

pub struct Ea;

impl Library for Ea {
    fn id(&self) -> &'static str {
        "ea"
    }

    fn launcher(&self, cx: &ScanContext) -> Option<Launcher> {
        let exe = registry::launcher_exe(cx.uninstall_entries(), &["origin2", "link2ea"], Some("EA app"))?;
        Some(Launcher::from_exe(Platform::Ea, "EA app", exe))
    }

    fn games(&self, cx: &ScanContext) -> Vec<Game> {
        cx.uninstall_entries().iter().filter_map(game).collect()
    }
}

/// The game that one "Installed apps" entry is for, when the EA installer
/// wrote it.
fn game(entry: &UninstallEntry) -> Option<Game> {
    if !is_ea_installer(&entry.uninstall_string) || entry.display_name.trim().is_empty() {
        return None;
    }
    let install_dir = registry::clean_path(&entry.install_location);
    let manifest = std::fs::read_to_string(install_dir.join(r"__Installer\installerdata.xml")).ok()?;
    let content_id = content_id(&manifest)?;
    let exe = program(entry, &install_dir)?;
    // The game's program starts it through the EA app (the app checks the
    // license first). The EA app's `origin2://game/launch` link needs the
    // offer id, which only the app's log holds.
    let launch = Action::Exe { path: exe.clone(), args: Vec::new(), working_dir: Some(install_dir.clone()) };
    let mut game = Game::new(
        format!("ea:{content_id}"),
        entry.display_name.trim().to_string(),
        Platform::Ea,
        Some(install_dir),
        launch,
    );
    game.icon_source = Some(exe);
    // The EA app's links can launch a game, or open its library or its
    // store, but not one game's page: the library is the nearest.
    game.show_in_launcher = Some(Action::Uri("origin2://library/open".into()));
    Some(game)
}

/// Whether an uninstall command is the EA installer's `Cleanup.exe`.
fn is_ea_installer(uninstall: &str) -> bool {
    let lower = uninstall.to_lowercase();
    lower.contains(r"\eainstaller\") && lower.contains("cleanup.exe")
}

/// The first `<contentID>` in `installerdata.xml`.
fn content_id(manifest: &str) -> Option<String> {
    let start = manifest.find("<contentID>")? + "<contentID>".len();
    let rest = &manifest[start..];
    let id = rest[..rest.find('<')?].trim();
    (!id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.')).then(|| id.to_string())
}

/// The game's program: the entry's icon, when it is an exe in the game folder.
fn program(entry: &UninstallEntry, install_dir: &Path) -> Option<PathBuf> {
    let icon = registry::icon_path(&entry.display_icon)?;
    let is_exe = icon.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe"));
    (is_exe && icon.starts_with(install_dir)).then_some(icon)
}

pub mod updates;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_content_id() {
        let xml = "<DiPManifest>\n  <contentIDs>\n    <contentID>1019681</contentID>\n  </contentIDs>";
        assert_eq!(content_id(xml).as_deref(), Some("1019681"));
        assert_eq!(content_id("<contentID></contentID>"), None);
        assert_eq!(content_id("<contentIDs/>"), None);
    }

    #[test]
    fn knows_the_ea_installer_by_its_cleanup_program() {
        assert!(is_ea_installer(
            r#""C:\Program Files (x86)\Common Files\EAInstaller\Jade Empire\Cleanup.exe" uninstall_game -autologging"#
        ));
        assert!(!is_ea_installer(r#""C:\Program Files (x86)\Steam\steam.exe" steam://uninstall/4080220"#));
    }
}
