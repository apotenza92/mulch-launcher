//! The EA app's update state for a game, from its own logs.
//!
//! The EA app keeps its state in encrypted files. Its verbose log
//! (`EADesktopVerbose.log`) gets one `sendInstallStatus` line with the
//! game's status as JSON each time the app shows the game, and each start
//! logs a `Telemetry Event [settings]` line with `"auto_games_update"`
//! ("Automatic game updates" in its settings). While the app downloads, it
//! logs the percent that it shows on its taskbar button
//! (`ProgressManager::Impl::updateTaskbar`): one value for all games.
//!
//! Other lines in these logs can hold an access token. This module reads
//! only the three kinds of line above, and keeps no other text.

use mulch_core::files;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

/// The current log, and the one the app rotated out.
const STATUS_LOG: &str = "EADesktopVerbose.log";
const OLD_STATUS_LOG: &str = "EADesktopVerbose.bak";
const SETTINGS_LOGS: &[&str] = &["EADesktop.log", "EADesktopVerbose.log", "EADesktop.bak", "EADesktopVerbose.bak"];

/// What the EA app last said about a game.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GameStatus {
    pub update_available: bool,
    pub updating: bool,
    /// How far the update is, when it is the only game that the app updates.
    pub percent: Option<u8>,
    /// From the log the app rotated out (the current log has no line for
    /// the game): the state can be long over.
    pub old: bool,
}

/// What one log file says.
#[derive(Clone, Debug, Default)]
struct LogFacts {
    /// By install folder (lower case, no trailing `\`), the last status.
    games: HashMap<String, GameStatus>,
    /// The last `auto_games_update` value.
    auto_games_update: Option<bool>,
    /// The last taskbar percent, while the app showed it.
    progress: Option<u8>,
}

fn logs_dir() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join(r"Electronic Arts\EA Desktop\Logs"))
}

/// The last status that the EA app logged for the game in `install_dir`.
pub fn game_status(install_dir: &Path) -> Option<GameStatus> {
    status_in(&logs_dir()?, install_dir)
}

fn status_in(dir: &Path, install_dir: &Path) -> Option<GameStatus> {
    let key = folder_key(&install_dir.to_string_lossy());
    let current = facts(&dir.join(STATUS_LOG));
    if let Some(status) = current.games.get(&key) {
        // The taskbar shows one percent for all games: use it only when
        // this game is the only one that the app updates.
        let alone = status.updating && current.games.values().filter(|g| g.updating).count() == 1;
        return Some(GameStatus { percent: current.progress.filter(|_| alone), ..*status });
    }
    let old = facts(&dir.join(OLD_STATUS_LOG)).games.get(&key).copied()?;
    Some(GameStatus { old: true, percent: None, ..old })
}

/// Whether "Automatic game updates" is on in the EA app, as it last logged.
pub fn auto_games_update() -> Option<bool> {
    let dir = logs_dir()?;
    // The newest file that has the value.
    let mut logs: Vec<(SystemTime, PathBuf)> = SETTINGS_LOGS
        .iter()
        .map(|name| dir.join(name))
        .filter_map(|path| Some((path.metadata().ok()?.modified().ok()?, path)))
        .collect();
    logs.sort_by_key(|(modified, _)| std::cmp::Reverse(*modified));
    logs.iter().find_map(|(_, path)| facts(path).auto_games_update)
}

fn folder_key(path: &str) -> String {
    path.trim().trim_end_matches(['\\', '/']).to_lowercase()
}

/// The facts in a log, read again only when the file changes.
fn facts(path: &Path) -> LogFacts {
    /// By file: its size and time when read, and its facts.
    type Cache = HashMap<PathBuf, (u64, SystemTime, LogFacts)>;
    static CACHE: Mutex<Option<Cache>> = Mutex::new(None);
    let Some((len, modified)) = path.metadata().ok().and_then(|m| Some((m.len(), m.modified().ok()?))) else {
        return LogFacts::default();
    };
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    let cache = cache.get_or_insert_with(HashMap::new);
    if let Some((l, m, facts)) = cache.get(path)
        && *l == len
        && *m == modified
    {
        return facts.clone();
    }
    // One line at a time: only the wanted lines are ever kept.
    let mut facts = LogFacts::default();
    files::scan_lines(path, is_wanted, |line| add_line(&mut facts, line));
    cache.insert(path.to_path_buf(), (len, modified, facts.clone()));
    facts
}

/// A status line, a settings line, or a taskbar progress line.
fn is_wanted(line: &str) -> bool {
    (line.contains("sendInstallStatus") && line.contains("onGameStatusUpdated"))
        || line.contains("Telemetry Event [settings]")
        || line.contains(PROGRESS)
}

const PROGRESS: &str = "ProgressManager::Impl::updateTaskbar";

fn add_line(facts: &mut LogFacts, line: &str) {
    if line.contains("Telemetry Event [settings]") {
        if let Some(on) = parse_auto_games_update(line) {
            facts.auto_games_update = Some(on);
        }
    } else if line.contains(PROGRESS) {
        facts.progress = parse_progress(line);
    } else if is_wanted(line) {
        for (folder, status) in parse_status_line(line) {
            facts.games.insert(folder, status);
        }
    }
}

#[cfg(test)]
fn parse_log(text: &str) -> LogFacts {
    let mut facts = LogFacts::default();
    text.lines().filter(|l| is_wanted(l)).for_each(|line| add_line(&mut facts, line));
    facts
}

/// The games in one `... onGameStatusUpdated signal to SPA: [...]` line.
fn parse_status_line(line: &str) -> Vec<(String, GameStatus)> {
    let Some((_, json)) = line.split_once("SPA: ") else { return Vec::new() };
    let Ok(serde_json::Value::Array(items)) = serde_json::from_str(json.trim()) else { return Vec::new() };
    items
        .iter()
        .filter_map(|item| {
            let folder = item["installPath"].as_str().filter(|p| !p.trim().is_empty())?;
            let status = &item["gameStatus"];
            let flag = |key: &str| status[key].as_bool().unwrap_or(false);
            let game = GameStatus {
                update_available: flag("updateavailable") || flag("updaterequired"),
                // A repair downloads files again, as an update does.
                updating: flag("updating") || flag("installing") || flag("repairing"),
                percent: None,
                old: false,
            };
            Some((folder_key(folder), game))
        })
        .collect()
}

/// The percent in `progress: value=95, range=[0, 100], paused=false,
/// visible=true`, when the app shows it.
fn parse_progress(line: &str) -> Option<u8> {
    let rest = &line[line.find(PROGRESS)?..];
    if !rest.contains("range=[0, 100]") || !rest.contains("visible=true") {
        return None;
    }
    let value = &rest[rest.find("value=")? + "value=".len()..];
    let digits: String = value.chars().take_while(char::is_ascii_digit).collect();
    digits.parse::<u8>().ok().filter(|p| *p <= 100)
}

fn parse_auto_games_update(line: &str) -> Option<bool> {
    let key = "\"auto_games_update\":";
    let rest = line[line.find(key)? + key.len()..].trim_start();
    if rest.starts_with("true") {
        Some(true)
    } else if rest.starts_with("false") {
        Some(false)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Lines from this PC's `EADesktopVerbose.log` (2026-11-26).
    const LOG: &str = r#"  1576	[2026-11-26T06:08:43.802Z]	PID: 29724	TID: 20148	VERBOSE 	(eax::ui::GamesManagerProxy::sendInstallStatus)	sendInstallStatus() called for offerId=[Origin.OFR.50.Q6MA4CC] from sendQueuedNotifications()
  1577	[2026-11-26T06:08:43.802Z]	PID: 29724	TID: 20148	VERBOSE 	(eax::ui::GamesManagerProxy::sendInstallStatus)	We will emit onGameStatusUpdated signal to SPA: [{"dlcChildren":[{"gameStatus":{"updateavailable":false,"updaterequired":false},"offerId":"Origin.OFR.50.DWWH73R"}],"gameStatus":{"externalSource":"STEAM","installed":true,"installing":false,"managedBy":"Steam","playing":false,"repairing":false,"uninstalling":false,"updateavailable":false,"updaterequired":false,"updating":false},"installInfo":{"cancelable":false,"installPhaseString":"INVALID","installReason":"NORMAL","installStatus":5,"installStatusString":"INSTALLED","installedLocale":"en_US","isInPlaceUpdate":false,"isKVP":false,"pausable":false},"installPath":"C:\\Program Files (x86)\\Steam\\steamapps\\common\\EA SPORTS FC 27\\","installedLocale":"en_US","isBaseGame":true,"localContentVersion":"1.0.142.20665","masterTitleId":"16425884","offerId":"Origin.OFR.50.Q6MA4CC"}]
  1600	[2026-11-26T06:08:44.000Z]	PID: 29724	TID: 20148	INFO 	(eax::Telemetry)	Telemetry Event [settings]: [{"appUptime":6.41,"settings":{"auto_app_update":true,"auto_games_update":false,"background_downloads":false},"status":"default","type":"preference"}]
  1601	[2026-11-26T06:08:45.000Z]	PID: 29724	TID: 20148	INFO 	(eax::Other)	launch {"accessToken":"(masked)","auto_games_update":true}
"#;

    #[test]
    fn reads_the_last_status_of_each_game() {
        let facts = parse_log(LOG);
        let key = folder_key(r"C:\Program Files (x86)\Steam\steamapps\common\EA SPORTS FC 27");
        assert_eq!(facts.games.get(&key), Some(&GameStatus::default()));
        assert_eq!(facts.games.len(), 1);

        let updating = LOG.replace(r#""installing":false"#, r#""installing":true"#);
        assert_eq!(
            parse_log(&updating).games[&key],
            GameStatus { update_available: false, updating: true, percent: None, old: false }
        );
        let waiting = LOG.replace(r#""updaterequired":false,"updating""#, r#""updaterequired":true,"updating""#);
        assert_eq!(
            parse_log(&waiting).games[&key],
            GameStatus { update_available: true, updating: false, percent: None, old: false }
        );
        let repairing = LOG.replace(r#""repairing":false"#, r#""repairing":true"#);
        assert!(parse_log(&repairing).games[&key].updating);
    }

    #[test]
    fn reads_a_log_file_line_by_line() {
        let dir = std::env::temp_dir().join(format!("mulch-ea-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("EADesktopVerbose.log");
        // Not UTF-8 in one line: read as lossy text, the rest still counts.
        let mut bytes = vec![b'b', b'a', b'd', b' ', 0xff, 0xfe, b'\n'];
        bytes.extend_from_slice(LOG.as_bytes());
        std::fs::write(&path, bytes).unwrap();
        let read = facts(&path);
        assert_eq!(read.games.len(), 1);
        assert_eq!(read.auto_games_update, Some(false));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn uses_the_old_log_only_when_the_current_one_has_no_line() {
        let dir = std::env::temp_dir().join(format!("mulch-ea-old-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let game = Path::new(r"C:\Program Files (x86)\Steam\steamapps\common\EA SPORTS FC 27");
        let updating = LOG.replace(r#""installing":false"#, r#""installing":true"#);
        std::fs::write(dir.join(OLD_STATUS_LOG), &updating).unwrap();
        std::fs::write(dir.join(STATUS_LOG), "no status lines").unwrap();
        let old = status_in(&dir, game).unwrap();
        assert!(old.old && old.updating);
        // The current log has a line: it wins, and it is not old.
        std::fs::write(dir.join(STATUS_LOG), LOG).unwrap();
        assert_eq!(status_in(&dir, game), Some(GameStatus::default()));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn takes_the_taskbar_percent_only_for_a_lone_update() {
        let dir = std::env::temp_dir().join(format!("mulch-ea-progress-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let game = Path::new(r"C:\Program Files (x86)\Steam\steamapps\common\EA SPORTS FC 27");
        let progress = "\t[2026-11-28T09:40:00.000Z]\tVERBOSE \t(eax::services::windowing::ProgressManager::Impl::updateTaskbar)\tprogress: value=42, range=[0, 100], paused=false, visible=true\n";
        let updating = LOG.replace(r#""installing":false"#, r#""installing":true"#);
        std::fs::write(dir.join(STATUS_LOG), format!("{updating}{progress}")).unwrap();
        assert_eq!(status_in(&dir, game).unwrap().percent, Some(42));
        // Hidden again: no percent.
        let hidden = progress.replace("visible=true", "visible=false");
        std::fs::write(dir.join(STATUS_LOG), format!("{updating}{progress}{hidden}")).unwrap();
        assert_eq!(status_in(&dir, game).unwrap().percent, None);
        // Two games update: the percent is for both, so it is not used.
        let other = updating.replace("EA SPORTS FC 27", "Other Game");
        std::fs::write(dir.join(STATUS_LOG), format!("{updating}{other}{progress}")).unwrap();
        assert_eq!(status_in(&dir, game).unwrap().percent, None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn reads_auto_update_only_from_the_settings_line() {
        // The last line also says "auto_games_update", but it is not a settings line.
        assert_eq!(parse_log(LOG).auto_games_update, Some(false));
        assert_eq!(parse_auto_games_update(r#"{"auto_games_update": true}"#), Some(true));
        assert_eq!(parse_auto_games_update(r#"{"auto_games_update":null}"#), None);
    }
}
