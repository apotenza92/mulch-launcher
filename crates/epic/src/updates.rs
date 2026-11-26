//! Epic's update settings and update state, for pinned games.
//!
//! - Each installed game has an "Auto update" setting (in the game's Manage
//!   window in Epic). Epic keeps it in `GameUserSettings.ini` as
//!   `<namespace>:<catalog item>:<app>_AutoUpdate=True|False` in an
//!   `[<account>_Settings]` section. A game with no line updates automatically.
//! - The same section holds `Allow_RetryCanceledUpdates` (after a failed or
//!   cancelled update, Epic tries again only when it is on) and, on some PCs,
//!   `Allow_AutoUpdate` (the switch for all games).
//! - A PC can have more than one account section. Changes go to one section
//!   only: the one that holds the game's `_AutoUpdate` key, else the first.
//! - Epic writes the file back while it runs: change it only while Epic is closed.
//!
//! No file says that a newer build exists. The update state comes from files
//! that Epic makes while it updates. Nobody saw these files during a real
//! update yet, so the state is best effort.

use super::{Manifest, manifests_dir};
use mulch_core::files;
use std::fs;
use std::io;
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

/// After a failed or cancelled update, Epic tries again only when this is on.
pub const RETRY_CANCELED: &str = "Allow_RetryCanceledUpdates";
/// Epic's switch for automatic updates of all games (not on every PC).
pub const AUTO_UPDATE: &str = "Allow_AutoUpdate";
/// A staging folder counts as an update in progress only if it changed this recently.
const STAGING_FRESH: Duration = Duration::from_secs(10 * 60);

fn settings_file() -> Option<PathBuf> {
    let saved = PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join(r"EpicGamesLauncher\Saved\Config");
    ["WindowsEditor", "Windows"].iter().map(|dir| saved.join(dir).join("GameUserSettings.ini")).find(|p| p.is_file())
}

/// Every installed app's manifest.
fn manifests() -> Vec<Manifest> {
    let Some(dir) = manifests_dir() else { return Vec::new() };
    let Ok(entries) = fs::read_dir(dir) else { return Vec::new() };
    entries
        .filter_map(Result::ok)
        .filter(|e| e.path().extension().is_some_and(|x| x.eq_ignore_ascii_case("item")))
        .filter_map(|e| serde_json::from_str(&fs::read_to_string(e.path()).ok()?).ok())
        .collect()
}

/// All `DownloadState_<account>.json` files (Epic's saved download queues), joined.
fn download_queues() -> String {
    let Some(dir) = manifests_dir().and_then(|d| Some(d.parent()?.join("DownloadManager"))) else {
        return String::new();
    };
    let Ok(entries) = fs::read_dir(dir) else { return String::new() };
    entries
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().starts_with("DownloadState_"))
        .filter_map(|e| fs::read_to_string(e.path()).ok())
        .collect::<Vec<_>>()
        .join("\n")
}

/// `<namespace>:<catalog item>:<app>`, the start of the game's keys in the settings file.
fn game_key(manifest: &Manifest) -> String {
    format!("{}:{}:{}", manifest.catalog_namespace, manifest.catalog_item_id, manifest.app_name)
}

/// Epic's files as read once, for one pass.
pub struct Snapshot {
    manifests: Vec<Manifest>,
    settings: String,
    queues: String,
}

impl Snapshot {
    pub fn load() -> Self {
        Self {
            manifests: manifests(),
            settings: settings_file().and_then(|f| fs::read_to_string(f).ok()).unwrap_or_default(),
            queues: download_queues(),
        }
    }

    fn manifest(&self, app_name: &str) -> Option<&Manifest> {
        self.manifests.iter().find(|m| m.app_name == app_name)
    }

    /// The folders of all installed Epic apps (to see if one of them runs).
    pub fn install_locations(&self) -> Vec<PathBuf> {
        self.manifests
            .iter()
            .filter(|m| !m.install_location.trim().is_empty())
            .map(|m| mulch_core::registry::clean_path(&m.install_location))
            .collect()
    }

    /// The file names of all installed Epic apps' programs (`LaunchExecutable`),
    /// to see a game whose path Windows doesn't show.
    pub fn launch_programs(&self) -> Vec<String> {
        self.manifests
            .iter()
            .filter_map(|m| m.launch_executable.rsplit(['\\', '/']).next().filter(|n| !n.is_empty()))
            .map(String::from)
            .collect()
    }

    /// The `_Settings` section for the game's changes.
    pub fn section_for(&self, app_name: &str) -> Option<String> {
        let key = format!("{}_AutoUpdate", game_key(self.manifest(app_name)?));
        settings_section(&self.settings, Some(&key))
    }

    /// Every `_Settings` section that has the game's `_AutoUpdate` key.
    pub fn sections_with(&self, app_name: &str) -> Vec<String> {
        let Some(manifest) = self.manifest(app_name) else { return Vec::new() };
        sections_with_key(&self.settings, &format!("{}_AutoUpdate", game_key(manifest)))
    }

    /// Whether Epic's auto update is off for the game.
    pub fn is_off(&self, app_name: &str) -> bool {
        let (Some(manifest), Some(section)) = (self.manifest(app_name), self.section_for(app_name)) else {
            return false;
        };
        let key = format!("{}_AutoUpdate", game_key(manifest));
        section_values(&self.settings, &section, &key).iter().any(|v| v.eq_ignore_ascii_case("false"))
    }

    /// The value of `key` in `section` (the first line, when there are more).
    pub fn setting(&self, section: &str, key: &str) -> Option<String> {
        section_values(&self.settings, section, key).into_iter().next()
    }

    /// The game's update state, or `None` when Epic doesn't list it.
    pub fn update_state(&self, app_name: &str) -> Option<UpdateState> {
        let manifest = self.manifest(app_name)?;
        let (updating, percent) = updating(manifest, &self.queues, SystemTime::now());
        let last_updated = self.section_for(app_name).and_then(|section| {
            let history = format!("{}_DownloadHistory", section.strip_suffix("_Settings")?);
            let key = format!("{}_LastUpdated", game_key(manifest));
            parse_time(&section_values(&self.settings, &history, &key).into_iter().next()?)
        });
        Some(UpdateState { updating, percent, last_updated })
    }

    /// Whether Epic updates any installed app now.
    pub fn any_updating(&self) -> bool {
        let now = SystemTime::now();
        self.manifests.iter().any(|m| updating(m, &self.queues, now).0)
    }
}

/// Turns the game's auto update on or off in `section` (only while Epic is
/// closed). An error of kind `NotFound` means Epic no longer lists the game.
pub fn set(app_name: &str, section: &str, on: bool) -> io::Result<()> {
    let manifest = manifests()
        .into_iter()
        .find(|m| m.app_name == app_name)
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no Epic manifest for the game"))?;
    let key = format!("{}_AutoUpdate", game_key(&manifest));
    set_account_setting(section, &key, Some(if on { "True" } else { "False" }))
}

/// Sets `key` in `section`, or removes it when `value` is `None` (only while
/// Epic is closed). See [`with_section_value`].
pub fn set_account_setting(section: &str, key: &str, value: Option<&str>) -> io::Result<()> {
    let file = settings_file().ok_or_else(|| io::Error::other("no Epic settings file"))?;
    let text = fs::read_to_string(&file)?;
    let changed = with_section_value(&text, section, key, value);
    if changed != text {
        files::replace_file(&file, &changed)?;
    }
    Ok(())
}

/// Where a game is with its updates, as far as Epic's files show.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UpdateState {
    /// Epic downloads or installs an update now (best effort).
    pub updating: bool,
    /// How far, 0 to 100, when the staging folder shows it (rough).
    pub percent: Option<u8>,
    /// When Epic last finished an update of it (Unix seconds).
    pub last_updated: Option<u64>,
}

/// Whether `manifest`'s app is updating, and how far. `queues` holds Epic's
/// download queue files.
fn updating(manifest: &Manifest, queues: &str, now: SystemTime) -> (bool, Option<u8>) {
    let path = |raw: &str| (!raw.trim().is_empty()).then(|| mulch_core::registry::clean_path(raw));
    // Old chunks from a stopped update don't count: something in it must have changed lately.
    let staging = path(&manifest.staging_location).filter(|dir| {
        files::newest_change(dir).is_some_and(|changed| now.duration_since(changed).unwrap_or_default() < STAGING_FRESH)
    });
    let staged = staging.as_deref().map(files::dir_size).unwrap_or(0);
    let pending = path(&manifest.pending_manifest_path).is_some_and(|p| p.is_file());
    let updating = pending || staged > 0 || manifest.is_incomplete_install || in_queue(manifest, queues);
    let percent = (updating && staged > 0 && manifest.install_size > 0 && staged <= manifest.install_size)
        .then(|| (staged * 100 / manifest.install_size) as u8);
    (updating, percent)
}

/// Whether a download queue names the app. A queue that names no installed
/// app says nothing (nobody saw its format with a download in it).
fn in_queue(manifest: &Manifest, queues: &str) -> bool {
    if queues.trim().len() <= 2 {
        return false;
    }
    let lower = queues.to_lowercase();
    queues.contains(&format!("\"{}\"", manifest.app_name))
        || (!manifest.installation_guid.is_empty() && lower.contains(&manifest.installation_guid.to_lowercase()))
}

/// `yyyy.MM.dd-HH.mm.ss` in UTC, as in `_LastUpdated`.
fn parse_time(value: &str) -> Option<u64> {
    let (date, time) = value.trim().split_once('-')?;
    let numbers = |text: &str| text.split('.').map(|p| p.parse::<u32>().ok()).collect::<Option<Vec<_>>>();
    let (date, time) = (numbers(date)?, numbers(time)?);
    let ([year, month, day], [hour, minute, second]) = (date.as_slice(), time.as_slice()) else { return None };
    files::unix_time(*year as i64, *month, *day, *hour, *minute, *second)
}

/// The `[<account>_Settings]` section that holds `key`, else the first such section.
fn settings_section(text: &str, key: Option<&str>) -> Option<String> {
    let sections = account_sections(text);
    key.and_then(|key| sections.iter().find(|s| !section_values(text, s, key).is_empty()).cloned())
        .or_else(|| sections.into_iter().next())
}

/// The names of all `[<account>_Settings]` sections, in file order.
fn account_sections(text: &str) -> Vec<String> {
    text.lines()
        .filter_map(|line| {
            let name = section_of(line)?;
            let account = name.strip_suffix("_Settings")?;
            (!account.is_empty() && account.chars().all(|c| c.is_ascii_alphanumeric())).then(|| name.to_string())
        })
        .collect()
}

/// Every `[<account>_Settings]` section that has `key`.
fn sections_with_key(text: &str, key: &str) -> Vec<String> {
    account_sections(text).into_iter().filter(|s| !section_values(text, s, key).is_empty()).collect()
}

fn section_of(line: &str) -> Option<&str> {
    line.trim().strip_prefix('[')?.strip_suffix(']')
}

/// The values of every `key` line in `[section]`.
fn section_values(text: &str, section: &str, key: &str) -> Vec<String> {
    let mut inside = false;
    let mut values = Vec::new();
    for line in text.lines() {
        if let Some(name) = section_of(line) {
            inside = name.eq_ignore_ascii_case(section);
        } else if inside
            && let Some((k, v)) = line.split_once('=')
            && k.trim().eq_ignore_ascii_case(key)
        {
            values.push(v.trim().to_string());
        }
    }
    values
}

/// `text` with every `key` line in `[section]` set to `value`. A missing key
/// goes after the section's last line. With `value` `None`, the key's line
/// is removed, but only when the section has exactly one. Lines in other
/// sections, and all other lines, stay as they were. Adds no section.
fn with_section_value(text: &str, section: &str, key: &str, value: Option<&str>) -> String {
    let count = section_values(text, section, key).len();
    if value.is_none() && count != 1 {
        return text.to_string();
    }
    let ending = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let mut out = String::with_capacity(text.len() + 64);
    let mut inside = false;
    // Where a missing key goes: after the section's last line that is not blank.
    let mut insert_at = None;
    for line in text.split_inclusive('\n') {
        let body = line.trim_end_matches(['\r', '\n']);
        if let Some(name) = section_of(body) {
            inside = name.eq_ignore_ascii_case(section);
            out.push_str(line);
            if inside {
                insert_at = Some(out.len());
            }
            continue;
        }
        if inside
            && let Some((k, _)) = body.split_once('=')
            && k.trim().eq_ignore_ascii_case(key)
        {
            if let Some(value) = value {
                out.push_str(&format!("{k}={value}{}", &line[body.len()..]));
            }
            continue;
        }
        out.push_str(line);
        if inside && !body.trim().is_empty() {
            insert_at = Some(out.len());
        }
    }
    if let (0, Some(value), Some(at)) = (count, value, insert_at) {
        let mut line = String::new();
        if !out[..at].ends_with('\n') {
            line.push_str(ending);
        }
        line.push_str(&format!("{key}={value}"));
        if out[..at].ends_with('\n') {
            line.push_str(ending);
        }
        out.insert_str(at, &line);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    /// Sections of this PC's real file (the namespaces are shortened), and a
    /// second account.
    const REAL: &str = "[Launcher]\r\nDefaultAppInstallLocation=D:\\Epic Games\r\n\r\n\
[47ad62cc4b6e4d9db8a688baccc2f427_DownloadHistory]\r\n\
9773aa1a:530145df:Sugar_InstallType=Update\r\n\
9773aa1a:530145df:Sugar_SeenStatus=False\r\n\
9773aa1a:530145df:Sugar_LastUpdated=2026.11.06-00.14.04\r\n\r\n\
[aaaa0000_Settings]\r\nAllow_RetryCanceledUpdates=False\r\n\r\n\
[47ad62cc4b6e4d9db8a688baccc2f427_Settings]\r\n\
9773aa1a:530145df:Sugar_AutoUpdate=False\r\n\
Allow_RetryCanceledUpdates=False\r\n\r\n\
[Portal.Shortcut]\r\nAutoCreate=True\r\n";
    const SECTION: &str = "47ad62cc4b6e4d9db8a688baccc2f427_Settings";
    const KEY: &str = "9773aa1a:530145df:Sugar_AutoUpdate";

    fn test_manifest(app: &str, guid: &str, staging: &Path, size: u64) -> Manifest {
        serde_json::from_value(serde_json::json!({
            "DisplayName": app, "InstallLocation": "", "AppName": app,
            "InstallationGuid": guid, "PendingManifestPath": "", "InstallSize": size,
            "StagingLocation": staging.to_string_lossy(),
        }))
        .unwrap()
    }

    #[test]
    fn picks_the_section_that_holds_the_game() {
        assert_eq!(settings_section(REAL, Some(KEY)).as_deref(), Some(SECTION));
        // No such key: the first account section.
        assert_eq!(settings_section(REAL, Some("x:y:Other_AutoUpdate")).as_deref(), Some("aaaa0000_Settings"));
        assert_eq!(settings_section("[Launcher]\n[_Settings]\n", None), None);
        assert_eq!(section_values(REAL, SECTION, RETRY_CANCELED), ["False"]);
        assert!(section_values(REAL, SECTION, AUTO_UPDATE).is_empty());
        let history = "47ad62cc4b6e4d9db8a688baccc2f427_DownloadHistory";
        let when = section_values(REAL, history, "9773aa1a:530145df:Sugar_LastUpdated").remove(0);
        assert_eq!(parse_time(&when), Some(1_793_924_044));
        assert_eq!(parse_time("2026.11.06"), None);
    }

    #[test]
    fn changes_lines_in_one_section_only() {
        let on = with_section_value(REAL, SECTION, RETRY_CANCELED, Some("True"));
        let expected = REAL.replace(
            "Sugar_AutoUpdate=False\r\nAllow_RetryCanceledUpdates=False",
            "Sugar_AutoUpdate=False\r\nAllow_RetryCanceledUpdates=True",
        );
        assert_eq!(on, expected);
        // The other account keeps its value.
        assert!(on.contains("[aaaa0000_Settings]\r\nAllow_RetryCanceledUpdates=False\r\n"));

        let added = with_section_value(REAL, SECTION, AUTO_UPDATE, Some("True"));
        let expected = REAL.replace(
            "Sugar_AutoUpdate=False\r\nAllow_RetryCanceledUpdates=False\r\n",
            "Sugar_AutoUpdate=False\r\nAllow_RetryCanceledUpdates=False\r\nAllow_AutoUpdate=True\r\n",
        );
        assert_eq!(added, expected);
        assert_eq!(with_section_value(&added, SECTION, AUTO_UPDATE, None), REAL);
        // No such section: nothing changes.
        assert_eq!(with_section_value(REAL, "nobody_Settings", AUTO_UPDATE, Some("True")), REAL);
    }

    #[test]
    fn finds_every_section_with_the_key() {
        let text = "[a1_Settings]\nK=True\n[b2_Settings]\nX=1\n[c3_Settings]\nK=True\n";
        assert_eq!(sections_with_key(text, "K"), ["a1_Settings", "c3_Settings"]);
        assert!(sections_with_key(text, "Y").is_empty());
    }

    #[test]
    fn keeps_duplicate_lines() {
        let text = "[a_Settings]\nK=False\nX=1\nK=False\n[b_Settings]\nK=False\n";
        // Both lines in the section change, and none is removed.
        assert_eq!(with_section_value(text, "a_Settings", "K", Some("True")), text.replacen("K=False", "K=True", 2));
        // Two lines: removing does nothing.
        assert_eq!(with_section_value(text, "a_Settings", "K", None), text);
        assert_eq!(
            with_section_value(text, "b_Settings", "K", None),
            "[a_Settings]\nK=False\nX=1\nK=False\n[b_Settings]\n"
        );
    }

    #[test]
    fn adds_a_key_to_the_last_section() {
        assert_eq!(with_section_value("[a_Settings]\nX=1", "a_Settings", "Y", Some("2")), "[a_Settings]\nX=1\nY=2");
        assert_eq!(with_section_value("[a_Settings]\nX=1\n", "a_Settings", "Y", Some("2")), "[a_Settings]\nX=1\nY=2\n");
    }

    #[test]
    fn sees_an_update_from_its_files() {
        let dir = std::env::temp_dir().join(format!("mulch-epic-test-{}", std::process::id()));
        let staging = dir.join("bps");
        let guid = "E3BBC26F85230E1821D5B2F30428053F";
        let game = test_manifest("Sugar", guid, &staging, 1000);
        let now = SystemTime::now();

        // Idle, as on this PC: no staging folder and an empty queue.
        assert_eq!(updating(&game, "[]", now), (false, None));
        // A queue that names only the other game, or no installed game: not updating.
        assert_eq!(updating(&game, r#"[{"AppName":"Fortnite"}]"#, now), (false, None));
        assert_eq!(updating(&game, r#"[{"x":1}]"#, now), (false, None));
        // A queue that names this game.
        let queue = format!(r#"[{{"InstallationGuid":"{}"}}]"#, guid.to_lowercase());
        assert!(updating(&game, &queue, now).0);

        // Chunks that changed just now: updating, with a rough percent.
        fs::create_dir_all(&staging).unwrap();
        fs::write(staging.join("chunk"), vec![0u8; 250]).unwrap();
        assert_eq!(updating(&game, "[]", now), (true, Some(25)));
        // The same chunks, 11 minutes later: an old, stopped update.
        assert_eq!(updating(&game, "[]", now + Duration::from_secs(11 * 60)), (false, None));
        fs::remove_dir_all(&dir).unwrap();
    }
}
