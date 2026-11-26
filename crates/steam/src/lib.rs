//! Steam: library folders from `libraryfolders.vdf` (covers every drive),
//! installed games from each library's `appmanifest_*.acf`, including when
//! each was last played.

mod vdf;

use mulch_core::registry::{self, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
use mulch_core::{Action, Art, Game, Launcher, Library, Platform, ScanContext};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

/// Steam's own redistributables and runtimes, and the publisher services
/// Steam installs alongside some games, and modding tools Steam lists as
/// their own apps, which aren't games.
const NOT_GAMES: &[&str] = &[
    "228980",  // Steamworks Common Redistributables
    "1070560", // Steam Linux Runtime
    "1391110", // Steam Linux Runtime - Soldier
    "1628350", // Steam Linux Runtime - Sniper
    "4099820", // Ubisoft Connect Services (installed with Ubisoft games)
    "2684660", // The Witcher 3 REDkit (modding tool)
];

/// `StateFlags` bit meaning the app's files are fully installed.
const FULLY_INSTALLED: u32 = 4;

pub struct Steam;

impl Library for Steam {
    fn id(&self) -> &'static str {
        "steam"
    }

    fn launcher(&self, cx: &ScanContext) -> Option<Launcher> {
        let exe = registry::launcher_exe(cx.uninstall_entries(), &["steam"], Some("Steam"))?;
        Some(Launcher::from_exe(Platform::Steam, "Steam", exe))
    }

    fn games(&self, _: &ScanContext) -> Vec<Game> {
        scan()
    }
}

pub fn steam_root() -> Option<PathBuf> {
    let raw = registry::string_any(
        &[
            (HKEY_CURRENT_USER, r"Software\Valve\Steam"),
            (HKEY_LOCAL_MACHINE, r"SOFTWARE\WOW6432Node\Valve\Steam"),
            (HKEY_LOCAL_MACHINE, r"SOFTWARE\Valve\Steam"),
        ],
        "SteamPath",
    )
    .or_else(|| {
        registry::string_any(
            &[(HKEY_LOCAL_MACHINE, r"SOFTWARE\WOW6432Node\Valve\Steam"), (HKEY_LOCAL_MACHINE, r"SOFTWARE\Valve\Steam")],
            "InstallPath",
        )
    })?;
    let root = registry::clean_path(&raw);
    root.is_dir().then_some(root)
}

fn library_folders(root: &Path) -> Vec<PathBuf> {
    let mut folders: Vec<PathBuf> = Vec::new();
    // libraryfolders.vdf lists every library, including the main one, with the
    // path's real capitalisation (the registry often stores it lowercased).
    if let Ok(text) = fs::read_to_string(root.join(r"steamapps\libraryfolders.vdf")) {
        let parsed = vdf::parse(&text);
        if let Some(libraries) = parsed.obj("libraryfolders") {
            folders
                .extend(libraries.objects().filter_map(|(_, library)| library.str("path")).map(registry::clean_path));
        }
    }
    folders.push(root.to_path_buf());

    let mut unique: Vec<PathBuf> = Vec::new();
    for folder in folders {
        if !unique.iter().any(|f| f.as_os_str().eq_ignore_ascii_case(folder.as_os_str())) {
            unique.push(folder);
        }
    }
    unique
}

/// Portrait cover art file names, best first. Older games use the first;
/// newer ones use `library_capsule.jpg`.
const COVER_NAMES: &[&str] = &["library_600x900.jpg", "library_capsule.jpg"];

/// Steam keeps cover art locally, either directly in the app's cache folder or
/// one level down in a hashed subfolder (newer clients).
fn cover_art(root: &Path, app_id: &str) -> Option<PathBuf> {
    let dir = root.join(r"appcache\librarycache").join(app_id);
    let subfolders: Vec<PathBuf> = fs::read_dir(&dir)
        .map(|entries| entries.filter_map(Result::ok).map(|e| e.path()).filter(|p| p.is_dir()).collect())
        .unwrap_or_default();
    COVER_NAMES.iter().find_map(|name| {
        std::iter::once(&dir).chain(&subfolders).map(|folder| folder.join(name)).find(|path| path.is_file())
    })
}

/// Last-played times from each Steam account's `localconfig.vdf`
/// (`UserLocalConfigStore > Software > Valve > Steam > apps > <appid> > LastPlayed`).
/// More complete than the install manifests, which often say 0 for games
/// played before a reinstall. With several accounts, the latest wins.
fn account_last_played(root: &Path) -> HashMap<String, u64> {
    let mut last_played = HashMap::new();
    let Ok(users) = fs::read_dir(root.join("userdata")) else { return last_played };
    for user in users.filter_map(Result::ok) {
        let Ok(text) = fs::read_to_string(user.path().join(r"config\localconfig.vdf")) else { continue };
        let parsed = vdf::parse(&text);
        let apps = parsed
            .obj("UserLocalConfigStore")
            .and_then(|s| s.obj("Software"))
            .and_then(|s| s.obj("Valve"))
            .and_then(|s| s.obj("Steam"))
            .and_then(|s| s.obj("apps"));
        for (app_id, app) in apps.into_iter().flat_map(|apps| apps.objects()) {
            if let Some(t) = app.str("LastPlayed").and_then(|t| t.parse::<u64>().ok()).filter(|&t| t > 0) {
                let entry = last_played.entry(app_id.clone()).or_insert(0);
                *entry = (*entry).max(t);
            }
        }
    }
    last_played
}

fn scan() -> Vec<Game> {
    let Some(root) = steam_root() else { return Vec::new() };
    let account_played = account_last_played(&root);
    let mut games = Vec::new();

    for library in library_folders(&root) {
        let steamapps = library.join("steamapps");
        let Ok(entries) = fs::read_dir(&steamapps) else { continue };
        for entry in entries.filter_map(Result::ok) {
            let name = entry.file_name().to_string_lossy().to_lowercase();
            if !(name.starts_with("appmanifest_") && name.ends_with(".acf")) {
                continue;
            }
            let Ok(text) = fs::read_to_string(entry.path()) else { continue };
            let parsed = vdf::parse(&text);
            let Some(app) = parsed.obj("AppState") else { continue };
            let (Some(app_id), Some(title)) = (app.str("appid"), app.str("name")) else { continue };
            if NOT_GAMES.contains(&app_id) {
                continue;
            }
            let flags: u32 = app.str("StateFlags").and_then(|f| f.parse().ok()).unwrap_or(0);
            let install_dir = app.str("installdir").map(|d| steamapps.join("common").join(d));
            let installed = flags & FULLY_INSTALLED != 0 && install_dir.as_ref().is_some_and(|d| d.is_dir());
            if !installed {
                continue;
            }

            let mut game = Game::new(
                format!("steam:{app_id}"),
                title.to_string(),
                Platform::Steam,
                install_dir,
                Action::Uri(format!("steam://rungameid/{app_id}")),
            );
            game.show_in_launcher = Some(Action::Uri(format!("steam://nav/games/details/{app_id}")));
            game.art = cover_art(&root, app_id).map(Art::Cover);
            // Steam records when each game was last played (0 = never), both in
            // the install manifest and per account; use whichever is later.
            let from_manifest = app.str("LastPlayed").and_then(|t| t.parse::<u64>().ok()).filter(|&t| t > 0);
            game.last_played = from_manifest.max(account_played.get(app_id).copied());
            games.push(game);
        }
    }
    games
}

/// Keeping games up to date: what Steam says about one installed game, and
/// its per-game auto-update setting.
pub mod updates {
    use super::{library_folders, steam_root, vdf};
    use mulch_core::registry::{self, HKEY_CURRENT_USER};
    use std::fs;
    use std::io;
    use std::path::{Path, PathBuf};

    /// `AutoUpdateBehavior` values (Properties > Updates in Steam).
    pub const ALWAYS: &str = "0";
    pub const HIGH_PRIORITY: &str = "2";

    /// `StateFlags` bits (Steam's `EAppState`).
    const UPDATE_REQUIRED: u32 = 2;
    const UPDATE_RUNNING: u32 = 256;
    const UPDATE_PAUSED: u32 = 512;
    const UPDATE_STARTED: u32 = 1024;
    const DOWNLOADING: u32 = 1_048_576;
    const STAGING: u32 = 2_097_152;
    const COMMITTING: u32 = 4_194_304;

    /// One game's update state, from its `appmanifest_<id>.acf`.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct AppState {
        pub flags: u32,
        pub auto_update: Option<String>,
        pub bytes_to_download: u64,
        pub bytes_downloaded: u64,
    }

    impl AppState {
        /// Steam is working on an update now.
        pub fn updating(&self) -> bool {
            self.flags & (UPDATE_RUNNING | UPDATE_STARTED | DOWNLOADING | STAGING | COMMITTING) != 0
        }

        /// An update is waiting (queued, paused or not started).
        pub fn update_waiting(&self) -> bool {
            !self.updating() && self.flags & (UPDATE_REQUIRED | UPDATE_PAUSED) != 0
        }

        /// How far the download is, 0 to 100, while updating.
        pub fn percent(&self) -> Option<u8> {
            (self.updating() && self.bytes_to_download > 0)
                .then(|| (self.bytes_downloaded.min(self.bytes_to_download) * 100 / self.bytes_to_download) as u8)
        }
    }

    /// The install manifest of `app_id`, in whichever library has it.
    pub fn manifest(app_id: &str) -> Option<PathBuf> {
        let root = steam_root()?;
        library_folders(&root)
            .into_iter()
            .map(|library| library.join("steamapps").join(format!("appmanifest_{app_id}.acf")))
            .find(|path| path.is_file())
    }

    pub fn read_state(manifest: &Path) -> Option<AppState> {
        parse_state(&fs::read_to_string(manifest).ok()?)
    }

    fn parse_state(text: &str) -> Option<AppState> {
        let parsed = vdf::parse(text);
        let app = parsed.obj("AppState")?;
        let number = |key: &str| app.str(key).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
        Some(AppState {
            flags: number("StateFlags") as u32,
            auto_update: app.str("AutoUpdateBehavior").map(String::from),
            bytes_to_download: number("BytesToDownload"),
            bytes_downloaded: number("BytesDownloaded"),
        })
    }

    /// Sets the game's `AutoUpdateBehavior`. Steam keeps its own copy while it
    /// runs and writes it back on exit, so only call this while Steam is closed.
    pub fn set_auto_update(manifest: &Path, value: &str) -> io::Result<()> {
        let text = fs::read_to_string(manifest)?;
        let changed = with_auto_update(&text, value).ok_or_else(|| io::Error::other("no AppState in the manifest"))?;
        if changed != text {
            mulch_core::files::replace_file(manifest, &changed)?;
        }
        Ok(())
    }

    /// `text` with its `AutoUpdateBehavior` line set to `value` (added after
    /// `StateFlags` if missing), keeping everything else as it was.
    fn with_auto_update(text: &str, value: &str) -> Option<String> {
        parse_state(text)?;
        let key = "\"AutoUpdateBehavior\"";
        let mut out = String::with_capacity(text.len() + 32);
        let mut found = false;
        for line in text.split_inclusive('\n') {
            let trimmed = line.trim_start();
            // Byte-safe: other lines can hold characters such as "™".
            let is_key =
                trimmed.as_bytes().get(..key.len()).is_some_and(|start| start.eq_ignore_ascii_case(key.as_bytes()));
            if !found && is_key {
                let indent = &line[..line.len() - trimmed.len()];
                let ending = if line.ends_with("\r\n") {
                    "\r\n"
                } else if line.ends_with('\n') {
                    "\n"
                } else {
                    ""
                };
                out.push_str(&format!("{indent}\"AutoUpdateBehavior\"\t\t\"{value}\"{ending}"));
                found = true;
            } else {
                out.push_str(line);
            }
        }
        if found {
            return Some(out);
        }
        // Not there: add it after StateFlags, with the same indent.
        let mut added = String::with_capacity(out.len() + 32);
        let mut done = false;
        for line in out.split_inclusive('\n') {
            added.push_str(line);
            let trimmed = line.trim_start();
            if !done && trimmed.to_ascii_lowercase().starts_with("\"stateflags\"") {
                let indent = &line[..line.len() - trimmed.len()];
                let ending = if line.ends_with("\r\n") { "\r\n" } else { "\n" };
                added.push_str(&format!("{indent}\"AutoUpdateBehavior\"\t\t\"{value}\"{ending}"));
                done = true;
            }
        }
        done.then_some(added)
    }

    /// Steam's own program.
    pub fn steam_exe() -> Option<PathBuf> {
        let exe = steam_root()?.join("steam.exe");
        exe.is_file().then_some(exe)
    }

    /// The Steam game running now, if any (Steam sets this while one runs).
    pub fn running_app_id() -> Option<u32> {
        let key = registry::open(HKEY_CURRENT_USER, r"Software\Valve\Steam")?;
        key.get_value::<u32, _>("RunningAppID").ok().filter(|&id| id != 0)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        const MANIFEST: &str = "\"AppState\"\r\n{\r\n\t\"appid\"\t\t\"730\"\r\n\t\"name\"\t\t\"STAR WARS™ Knights\"\r\n\t\"StateFlags\"\t\t\"1026\"\r\n\t\"BytesToDownload\"\t\t\"200\"\r\n\t\"BytesDownloaded\"\t\t\"50\"\r\n\t\"AutoUpdateBehavior\"\t\t\"0\"\r\n}\r\n";

        #[test]
        fn reads_update_progress() {
            let state = parse_state(MANIFEST).unwrap();
            assert!(state.updating());
            assert!(!state.update_waiting());
            assert_eq!(state.percent(), Some(25));
            assert_eq!(state.auto_update.as_deref(), Some("0"));
        }

        #[test]
        fn an_update_not_started_is_waiting() {
            let state = parse_state(&MANIFEST.replace("1026", "6")).unwrap();
            assert!(state.update_waiting());
            assert_eq!(state.percent(), None);
        }

        #[test]
        fn changes_only_the_auto_update_line() {
            let changed = with_auto_update(MANIFEST, HIGH_PRIORITY).unwrap();
            assert_eq!(changed, MANIFEST.replace("\"AutoUpdateBehavior\"\t\t\"0\"", "\"AutoUpdateBehavior\"\t\t\"2\""));
        }

        #[test]
        fn adds_a_missing_auto_update_line() {
            let without = MANIFEST.replace("\t\"AutoUpdateBehavior\"\t\t\"0\"\r\n", "");
            let changed = with_auto_update(&without, HIGH_PRIORITY).unwrap();
            assert_eq!(parse_state(&changed).unwrap().auto_update.as_deref(), Some("2"));
            assert!(changed.contains("\"StateFlags\"\t\t\"1026\"\r\n\t\"AutoUpdateBehavior\"\t\t\"2\"\r\n"));
        }
    }
}
