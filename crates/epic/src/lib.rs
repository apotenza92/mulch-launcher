//! Epic Games Store: one JSON `.item` manifest per installed app. Epic keeps
//! play history in your online account only, so there's no local last-played.

use mulch_core::registry::{self, HKEY_LOCAL_MACHINE};
use mulch_core::{Action, Game, Launcher, Library, Platform, ScanContext};
use serde::Deserialize;
use std::fs;
use std::path::PathBuf;

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Manifest {
    display_name: String,
    install_location: String,
    app_name: String,
    #[serde(default)]
    main_game_app_name: Option<String>,
    #[serde(default)]
    catalog_namespace: String,
    #[serde(default)]
    catalog_item_id: String,
    #[serde(default)]
    app_categories: Vec<String>,
    #[serde(default)]
    compatible_apps: Vec<String>,
    #[serde(default)]
    launch_executable: String,
    #[serde(default, rename = "bIsIncompleteInstall")]
    is_incomplete_install: bool,
}

pub struct Epic;

impl Library for Epic {
    fn id(&self) -> &'static str {
        "epic"
    }

    fn launcher(&self, cx: &ScanContext) -> Option<Launcher> {
        let exe =
            registry::launcher_exe(cx.uninstall_entries(), &["com.epicgames.launcher"], Some("Epic Games Launcher"))?;
        Some(Launcher::from_exe(Platform::Epic, "Epic Games", exe))
    }

    fn games(&self, _: &ScanContext) -> Vec<Game> {
        scan()
    }
}

fn manifests_dir() -> Option<PathBuf> {
    // Epic records its data folder in the registry; ProgramData is the fallback.
    let from_registry = registry::string_any(
        &[
            (HKEY_LOCAL_MACHINE, r"SOFTWARE\WOW6432Node\Epic Games\EpicGamesLauncher"),
            (HKEY_LOCAL_MACHINE, r"SOFTWARE\Epic Games\EpicGamesLauncher"),
        ],
        "AppDataPath",
    )
    .map(|p| registry::clean_path(&p).join("Manifests"));
    let fallback =
        std::env::var_os("ProgramData").map(|p| PathBuf::from(p).join(r"Epic\EpicGamesLauncher\Data\Manifests"));
    [from_registry, fallback].into_iter().flatten().find(|p| p.is_dir())
}

fn scan() -> Vec<Game> {
    let Some(dir) = manifests_dir() else { return Vec::new() };
    let Ok(entries) = fs::read_dir(dir) else { return Vec::new() };
    let mut games = Vec::new();

    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        if !path.extension().is_some_and(|e| e.eq_ignore_ascii_case("item")) {
            continue;
        }
        let Ok(text) = fs::read_to_string(&path) else { continue };
        let Ok(manifest) = serde_json::from_str::<Manifest>(&text) else { continue };

        let has = |category: &str| manifest.app_categories.iter().any(|c| c == category);
        // Same rules as Playnite: launchable add-ons count, other add-ons and
        // Unreal Engine plugins don't.
        let is_game = has("games")
            && !(has("addons") && !has("addons/launchable"))
            && !has("plugins")
            && !has("plugins/engine")
            && !manifest.compatible_apps.iter().any(|a| a.starts_with("UE_"));
        // DLC and add-ons have their own manifest pointing at the main game.
        // Games themselves leave this empty or point at themselves.
        let is_addon =
            manifest.main_game_app_name.as_deref().is_some_and(|main| !main.is_empty() && main != manifest.app_name);
        let install_dir = registry::clean_path(&manifest.install_location);
        if !is_game || is_addon || manifest.is_incomplete_install || !install_dir.is_dir() {
            continue;
        }

        let launch_id =
            format!("{}%3A{}%3A{}", manifest.catalog_namespace, manifest.catalog_item_id, manifest.app_name);
        let mut game = Game::new(
            format!("epic:{}", manifest.app_name),
            manifest.display_name,
            Platform::Epic,
            Some(install_dir.clone()),
            Action::Uri(format!("com.epicgames.launcher://apps/{launch_id}?action=launch&silent=true")),
        );
        game.icon_source = Some(install_dir.join(&manifest.launch_executable)).filter(|p| p.is_file());
        // Epic's documented links only open store pages by a "slug" that local
        // data doesn't record, so this opens the Epic library instead.
        game.show_in_launcher = Some(Action::Uri("com.epicgames.launcher://store/library".into()));
        games.push(game);
    }
    games
}

/// Each installed game's "Auto update" setting (in the game's Manage
/// window in Epic). Epic keeps it in `GameUserSettings.ini` as
/// `<namespace>:<catalog item>:<app>_AutoUpdate=True|False`, one line per
/// signed-in account, and writes the file back while it runs: change it only
/// while Epic is closed. A game with no line updates automatically.
pub mod updates {
    use super::{Manifest, manifests_dir};
    use std::fs;
    use std::io;
    use std::path::PathBuf;

    fn settings_file() -> Option<PathBuf> {
        let saved = PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join(r"EpicGamesLauncher\Saved\Config");
        ["WindowsEditor", "Windows"]
            .iter()
            .map(|dir| saved.join(dir).join("GameUserSettings.ini"))
            .find(|p| p.is_file())
    }

    /// `<namespace>:<catalog item>:<app>_AutoUpdate` for an installed game.
    fn key(app_name: &str) -> Option<String> {
        let dir = manifests_dir()?;
        fs::read_dir(dir).ok()?.filter_map(Result::ok).find_map(|entry| {
            let manifest: Manifest = serde_json::from_str(&fs::read_to_string(entry.path()).ok()?).ok()?;
            (manifest.app_name == app_name)
                .then(|| format!("{}:{}:{}_AutoUpdate", manifest.catalog_namespace, manifest.catalog_item_id, app_name))
        })
    }

    /// Whether Epic's auto update is off for the game (for any account).
    pub fn is_off(app_name: &str) -> bool {
        let (Some(key), Some(file)) = (key(app_name), settings_file()) else { return false };
        fs::read_to_string(file).is_ok_and(|text| values(&text, &key).iter().any(|on| !on))
    }

    /// Turns the game's auto update on or off (only while Epic is closed).
    pub fn set(app_name: &str, on: bool) -> io::Result<()> {
        let key = key(app_name).ok_or_else(|| io::Error::other("no Epic manifest for the game"))?;
        let file = settings_file().ok_or_else(|| io::Error::other("no Epic settings file"))?;
        let text = fs::read_to_string(&file)?;
        let changed = with_value(&text, &key, on);
        if changed != text {
            fs::write(file, changed)?;
        }
        Ok(())
    }

    fn values(text: &str, key: &str) -> Vec<bool> {
        text.lines()
            .filter_map(|line| line.trim().split_once('='))
            .filter(|(k, _)| k.trim().eq_ignore_ascii_case(key))
            .map(|(_, v)| v.trim().eq_ignore_ascii_case("true"))
            .collect()
    }

    /// `text` with every `key=` line set to `on`, keeping everything else.
    fn with_value(text: &str, key: &str, on: bool) -> String {
        text.split_inclusive('\n')
            .map(|line| {
                let body = line.trim_end_matches(['\r', '\n']);
                match body.split_once('=') {
                    Some((k, _)) if k.trim().eq_ignore_ascii_case(key) => {
                        format!("{k}={}{}", if on { "True" } else { "False" }, &line[body.len()..])
                    }
                    _ => line.to_string(),
                }
            })
            .collect()
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        const KEY: &str = "ns:item:Sugar_AutoUpdate";
        const INI: &str = "[acc_Settings]\r\nns:item:Sugar_AutoUpdate=False\r\nAllow_RetryCanceledUpdates=False\r\n";

        #[test]
        fn reads_and_turns_on_auto_update() {
            assert_eq!(values(INI, KEY), vec![false]);
            let on = with_value(INI, KEY, true);
            assert_eq!(on, INI.replace("Sugar_AutoUpdate=False", "Sugar_AutoUpdate=True"));
            assert_eq!(values(&on, KEY), vec![true]);
            assert_eq!(with_value(&on, KEY, false), INI);
        }
    }
}
