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
    #[serde(default)]
    installation_guid: String,
    #[serde(default)]
    pending_manifest_path: String,
    #[serde(default)]
    staging_location: String,
    #[serde(default)]
    install_size: u64,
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

/// Epic's install records (`.item` files). While Epic updates, repairs or
/// installs a game, it moves the game's record into `Pending`: those count
/// too. A record in the main folder wins over one in `Pending` with the same name.
fn item_files() -> Vec<PathBuf> {
    let Some(dir) = manifests_dir() else { return Vec::new() };
    let items = |dir: &std::path::Path| -> Vec<PathBuf> {
        let Ok(entries) = fs::read_dir(dir) else { return Vec::new() };
        entries
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("item")))
            .collect()
    };
    let mut files = items(&dir);
    for pending in items(&dir.join("Pending")) {
        if !files.iter().any(|f| f.file_name() == pending.file_name()) {
            files.push(pending);
        }
    }
    files
}

fn scan() -> Vec<Game> {
    let mut games = Vec::new();

    for path in item_files() {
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
        // Epic also marks a game incomplete while it updates or repairs it: that
        // game stays (its program is there); a first install does not.
        let program = (!manifest.launch_executable.is_empty()).then(|| install_dir.join(&manifest.launch_executable));
        let unfinished = manifest.is_incomplete_install && !program.as_deref().is_some_and(std::path::Path::is_file);
        if !is_game || is_addon || unfinished || !install_dir.is_dir() {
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

pub mod updates;
