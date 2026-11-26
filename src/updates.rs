//! Keeps pinned games up to date while MulchLauncher runs, whatever launcher
//! they come from:
//!
//! - Steam: each pinned game gets Steam's own "High priority: always
//!   auto-update this game before others" setting, and Steam is kept running
//!   in the background, so it downloads their updates first. Steam keeps its
//!   own copy of that setting while it runs, so when it must change, Steam is
//!   closed (only while no Steam game is running), the setting is written,
//!   and Steam is started again in the background. Unpinning puts back the
//!   game's earlier setting (kept in `steam-auto-update.json`).
//! - Epic, EA, Ubisoft, GOG, Battle.net and Rockstar update installed games
//!   on their own while they run: their launcher is kept running, minimised.
//!   If a pinned Epic game's own "Auto update" is off, it is turned on while
//!   Epic is closed (and back off when unpinned, kept in `epic-auto-update.json`).
//!   These launchers draw their pages in ways Windows UI Automation can't
//!   see, so nothing here can press their buttons.
//! - Xbox games: the Microsoft Store updates them.
//!
//! A pass ([`Updater::check`]) blocks (closing Steam can take a minute), so
//! run it off the UI thread.

use mulch_core::{Action, Game, Launcher, Platform};
use mulch_steam::updates as steam;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

/// Where a pinned game is with its updates.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    /// Checking for the first time.
    Checking,
    UpToDate,
    /// Downloading or installing an update, with how far it is when known.
    Updating(Option<u8>),
    /// Steam has an update for it, not started yet.
    Queued,
    /// Steam must restart to put it first, and a Steam game is running.
    WaitingForGame,
    /// Steam doesn't list it (any more).
    NotInSteam,
    /// Its launcher is running and updates it.
    KeptByLauncher(&'static str),
    /// Its launcher's own auto update is off for it, and the launcher runs,
    /// so the setting can't be changed until the launcher closes.
    AutoUpdateOff(&'static str),
    /// Its launcher was just started, to update it.
    StartingLauncher(&'static str),
    /// Its launcher isn't installed, or can't be started from here.
    NoLauncher,
    /// The Microsoft Store updates it.
    Store,
    /// Added by hand: nothing here can update it.
    Manual,
}

impl Status {
    pub fn label(&self) -> String {
        match self {
            Status::Checking => "Checking for updates".into(),
            Status::UpToDate => "Up to date. Steam updates it first".into(),
            Status::Updating(Some(percent)) => format!("Updating {percent}%"),
            Status::Updating(None) => "Updating".into(),
            Status::Queued => "Update waiting in Steam".into(),
            Status::WaitingForGame => "Steam will put it first when your game closes".into(),
            Status::NotInSteam => "Steam doesn't list it".into(),
            Status::KeptByLauncher(name) => format!("{name} is running and keeps it up to date"),
            Status::StartingLauncher(name) => format!("Starting {name} to update it"),
            Status::AutoUpdateOff(name) => {
                format!("Auto update is off for it in {name}. MulchLauncher turns it on when {name} next closes")
            }
            Status::NoLauncher => "Its launcher isn't installed".into(),
            Status::Store => "The Microsoft Store keeps it up to date".into(),
            Status::Manual => "Games added by hand can't be updated from here".into(),
        }
    }

    /// Worth showing on the tile itself (the rest shows on hover).
    pub fn is_busy(&self) -> bool {
        matches!(self, Status::Updating(_) | Status::Queued | Status::WaitingForGame)
    }

    /// A short form for the tile.
    pub fn short(&self) -> String {
        match self {
            Status::Updating(Some(percent)) => format!("Updating {percent}%"),
            Status::Updating(None) => "Updating".into(),
            Status::Queued => "Update waiting".into(),
            Status::WaitingForGame => "Update after game".into(),
            other => other.label(),
        }
    }
}

/// How often to check while there are pinned games.
pub const CHECK_INTERVAL: Duration = Duration::from_secs(60);
/// Steam is restarted at most this often, in case something keeps undoing the setting.
const STEAM_RESTART_GAP: Duration = Duration::from_secs(10 * 60);
/// A launcher (Steam too) closed by the user is started again after this long.
const LAUNCHER_START_GAP: Duration = Duration::from_secs(10 * 60);
/// How long Steam gets to close.
const STEAM_EXIT_WAIT: Duration = Duration::from_secs(90);
/// How long after starting a launcher its windows are minimised as they open.
const MINIMISE_FOR: Duration = Duration::from_secs(90);

#[derive(Default)]
pub struct Updater {
    last_steam_restart: Option<Instant>,
    /// When each launcher (by its program) was last started from here.
    started: HashMap<PathBuf, Instant>,
}

impl Updater {
    /// One pass: makes sure each pinned game will be updated, and returns
    /// where each is (by game id).
    pub fn check(&mut self, pinned: &[Game], launchers: &[Launcher]) -> HashMap<String, Status> {
        let mut statuses = HashMap::new();
        let processes = mulch_history::processes();
        let steam_ids: Vec<(&str, &str)> = pinned
            .iter()
            .filter(|g| g.platform == Platform::Steam)
            .filter_map(|g| Some((g.id.as_str(), g.id.strip_prefix("steam:")?)))
            .collect();
        self.check_steam(&steam_ids, &processes, &mut statuses);
        let epic_off = check_epic(pinned, launchers, &processes);

        for game in pinned {
            let status = match game.platform {
                Platform::Steam => continue,
                Platform::Xbox => Status::Store,
                Platform::Manual => Status::Manual,
                platform => match self.keep_running(platform, launchers, &processes) {
                    Status::KeptByLauncher(name) if epic_off.contains(&game.id) => Status::AutoUpdateOff(name),
                    status => status,
                },
            };
            statuses.insert(game.id.clone(), status);
        }
        statuses
    }

    fn check_steam(
        &mut self,
        pinned: &[(&str, &str)],
        processes: &[(u32, String)],
        statuses: &mut HashMap<String, Status>,
    ) {
        let mut backup = Backup::load();
        let unpinned: Vec<String> =
            backup.0.keys().filter(|app| !pinned.iter().any(|(_, id)| id == *app)).cloned().collect();
        if pinned.is_empty() && unpinned.is_empty() {
            return;
        }
        let Some(exe) = steam::steam_exe() else {
            for (game, _) in pinned {
                statuses.insert(game.to_string(), Status::NoLauncher);
            }
            return;
        };
        let manifests: Vec<(&str, &str, Option<PathBuf>)> =
            pinned.iter().map(|&(game, app)| (game, app, steam::manifest(app))).collect();
        let needs_priority = |manifest: &Path| {
            steam::read_state(manifest).is_some_and(|s| s.auto_update.as_deref() != Some(steam::HIGH_PRIORITY))
        };
        let to_raise: Vec<(&str, &Path)> = manifests
            .iter()
            .filter_map(|(_, app, m)| Some((*app, m.as_deref()?)))
            .filter(|(_, m)| needs_priority(m))
            .collect();

        let mut running = is_running(processes, &exe);
        let mut waiting_for_game = false;
        if !to_raise.is_empty() || (!unpinned.is_empty() && !running) {
            let can_write = if !running {
                true
            } else if to_raise.is_empty() {
                // Only settings to put back: that can wait for Steam to close.
                false
            } else if steam::running_app_id().is_some() {
                waiting_for_game = true;
                false
            } else if self.last_steam_restart.is_some_and(|at| at.elapsed() < STEAM_RESTART_GAP) {
                false
            } else {
                // Close Steam, so it doesn't write its own copy back over ours.
                self.last_steam_restart = Some(Instant::now());
                mulch_launcher_trace("closing Steam to put pinned games first");
                let _ = Command::new(&exe).arg("-shutdown").spawn();
                let started = Instant::now();
                while started.elapsed() < STEAM_EXIT_WAIT && is_running(&mulch_history::processes(), &exe) {
                    std::thread::sleep(Duration::from_secs(1));
                }
                running = is_running(&mulch_history::processes(), &exe);
                !running
            };
            if can_write {
                for (app, manifest) in &to_raise {
                    let earlier = steam::read_state(manifest).and_then(|s| s.auto_update);
                    backup.0.entry(app.to_string()).or_insert_with(|| earlier.unwrap_or_else(|| steam::ALWAYS.into()));
                    if let Err(error) = steam::set_auto_update(manifest, steam::HIGH_PRIORITY) {
                        mulch_launcher_trace(&format!("Steam priority for {app}: {error}"));
                    }
                }
                for app in &unpinned {
                    if let (Some(manifest), Some(earlier)) = (steam::manifest(app), backup.0.get(app)) {
                        let _ = steam::set_auto_update(&manifest, earlier);
                    }
                    backup.0.remove(app);
                }
                backup.save();
            }
        }

        // Steam only downloads while it runs.
        if !pinned.is_empty() && !running {
            let recently = self.started.get(&exe).is_some_and(|at| at.elapsed() < LAUNCHER_START_GAP);
            if !recently || self.last_steam_restart.is_some_and(|at| at.elapsed() < STEAM_EXIT_WAIT * 2) {
                mulch_launcher_trace("starting Steam in the background");
                if Command::new(&exe).arg("-silent").spawn().is_ok() {
                    self.started.insert(exe.clone(), Instant::now());
                }
            }
        }

        for (game, _, manifest) in manifests {
            let state = manifest.as_deref().and_then(steam::read_state);
            let status = match state {
                None => Status::NotInSteam,
                Some(state) if state.updating() => Status::Updating(state.percent()),
                Some(state) if state.auto_update.as_deref() != Some(steam::HIGH_PRIORITY) => {
                    if waiting_for_game {
                        Status::WaitingForGame
                    } else {
                        Status::Checking
                    }
                }
                Some(state) if state.update_waiting() => Status::Queued,
                Some(_) => Status::UpToDate,
            };
            statuses.insert(game.to_string(), status);
        }
    }

    /// Makes sure the launcher for `platform` runs (minimised), as it updates
    /// its games itself while running.
    fn keep_running(&mut self, platform: Platform, launchers: &[Launcher], processes: &[(u32, String)]) -> Status {
        let Some(launcher) = launchers.iter().find(|l| l.platform == Some(platform)) else {
            return Status::NoLauncher;
        };
        let Action::Exe { path, .. } = &launcher.open else { return Status::NoLauncher };
        let Some(folder) = path.parent() else { return Status::NoLauncher };
        // Some launchers start a second program from the same folder and exit.
        if !processes_in(processes, folder).is_empty() {
            return Status::KeptByLauncher(launcher.name);
        }
        if self.started.get(path).is_some_and(|at| at.elapsed() < LAUNCHER_START_GAP) {
            return Status::StartingLauncher(launcher.name);
        }
        mulch_launcher_trace(&format!("starting {} in the background", launcher.name));
        let mut command = Command::new(path);
        command.args(background_args(platform));
        if let Some(dir) = path.parent() {
            command.current_dir(dir);
        }
        if command.spawn().is_err() {
            return Status::NoLauncher;
        }
        self.started.insert(path.clone(), Instant::now());
        let folder = folder.to_path_buf();
        std::thread::spawn(move || minimise_windows_from(&folder, MINIMISE_FOR));
        Status::StartingLauncher(launcher.name)
    }
}

/// Turns on Epic's own auto update for pinned Epic games, and puts it back
/// off for games unpinned since, while Epic is closed. Returns the pinned
/// games whose auto update is still off.
fn check_epic(pinned: &[Game], launchers: &[Launcher], processes: &[(u32, String)]) -> Vec<String> {
    use mulch_epic::updates as epic;
    let mut turned_on = EpicBackup::load();
    let apps: Vec<(&str, &str)> = pinned
        .iter()
        .filter(|g| g.platform == Platform::Epic)
        .filter_map(|g| Some((g.id.as_str(), g.id.strip_prefix("epic:")?)))
        .collect();
    if apps.is_empty() && turned_on.0.is_empty() {
        return Vec::new();
    }
    let epic_runs = launchers
        .iter()
        .find(|l| l.platform == Some(Platform::Epic))
        .and_then(|l| match &l.open {
            Action::Exe { path, .. } => path.parent().map(Path::to_path_buf),
            _ => None,
        })
        .is_some_and(|folder| !processes_in(processes, &folder).is_empty());
    mulch_launcher_trace(&format!("Epic: pinned {apps:?}, turned on {:?}, Epic runs {epic_runs}", turned_on.0));
    let mut off = Vec::new();
    for (id, app) in &apps {
        if !epic::is_off(app) {
            continue;
        }
        if !epic_runs && epic::set(app, true).is_ok() {
            turned_on.0.insert(app.to_string());
        } else {
            off.push(id.to_string());
        }
    }
    if !epic_runs {
        let unpinned: Vec<String> =
            turned_on.0.iter().filter(|app| !apps.iter().any(|(_, a)| a == *app)).cloned().collect();
        for app in unpinned {
            let _ = epic::set(&app, false);
            turned_on.0.remove(&app);
        }
    }
    turned_on.save();
    off
}

/// Epic games whose auto update MulchLauncher turned on, to turn off again when unpinned.
#[derive(Default)]
struct EpicBackup(std::collections::BTreeSet<String>);

impl EpicBackup {
    fn path() -> Option<PathBuf> {
        mulch_core::paths::data_dir().map(|d| d.join("epic-auto-update.json"))
    }

    fn load() -> Self {
        Self(
            Self::path()
                .and_then(|p| std::fs::read_to_string(p).ok())
                .and_then(|text| serde_json::from_str(&text).ok())
                .unwrap_or_default(),
        )
    }

    fn save(&self) {
        let Some(path) = Self::path() else { return };
        if self.0.is_empty() {
            let _ = std::fs::remove_file(path);
        } else if let Ok(text) = serde_json::to_string_pretty(&self.0) {
            let _ = std::fs::write(path, text);
        }
    }
}

/// Arguments that start a launcher in the background, where it has them (it
/// uses the same ones when Windows starts it).
fn background_args(platform: Platform) -> &'static [&'static str] {
    match platform {
        Platform::Epic => &["-silent", "-launchcontext=boot"],
        _ => &[],
    }
}

fn is_running(processes: &[(u32, String)], exe: &Path) -> bool {
    let exe = exe.to_string_lossy();
    processes.iter().any(|(_, path)| path.eq_ignore_ascii_case(&exe))
}

/// Ids of processes whose program is in `folder` (or below it).
fn processes_in(processes: &[(u32, String)], folder: &Path) -> Vec<u32> {
    let folder = format!("{}\\", folder.to_string_lossy().trim_end_matches('\\')).to_lowercase();
    processes.iter().filter(|(_, path)| path.to_lowercase().starts_with(&folder)).map(|(id, _)| *id).collect()
}

/// For `how_long`, minimises each window that a program in `folder` shows
/// (once each, so a window the user opens again stays open).
fn minimise_windows_from(folder: &Path, how_long: Duration) {
    use windows::Win32::Foundation::{HWND, LPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GW_OWNER, GetWindow, GetWindowThreadProcessId, IsWindowVisible, SW_MINIMIZE, ShowWindow,
    };
    use windows::core::BOOL;

    unsafe extern "system" fn collect(hwnd: HWND, list: LPARAM) -> BOOL {
        let list = unsafe { &mut *(list.0 as *mut Vec<(isize, u32)>) };
        let mut pid = 0;
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        let top_level = unsafe { GetWindow(hwnd, GW_OWNER) }.is_err();
        if unsafe { IsWindowVisible(hwnd) }.as_bool() && top_level {
            list.push((hwnd.0 as isize, pid));
        }
        BOOL(1)
    }

    let started = Instant::now();
    let mut done: Vec<isize> = Vec::new();
    while started.elapsed() < how_long {
        let ids = processes_in(&mulch_history::processes(), folder);
        let mut windows: Vec<(isize, u32)> = Vec::new();
        unsafe {
            let _ = EnumWindows(Some(collect), LPARAM(&mut windows as *mut _ as isize));
        }
        for (hwnd, pid) in windows {
            if ids.contains(&pid) && !done.contains(&hwnd) {
                done.push(hwnd);
                unsafe {
                    let _ = ShowWindow(HWND(hwnd as *mut _), SW_MINIMIZE);
                }
            }
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

/// Each Steam game's own auto-update setting from before it was pinned, by app id.
#[derive(Default)]
struct Backup(BTreeMap<String, String>);

impl Backup {
    fn path() -> Option<PathBuf> {
        mulch_core::paths::data_dir().map(|d| d.join("steam-auto-update.json"))
    }

    fn load() -> Self {
        let map = Self::path()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        Self(map)
    }

    fn save(&self) {
        let Some(path) = Self::path() else { return };
        if self.0.is_empty() {
            let _ = std::fs::remove_file(path);
            return;
        }
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Ok(text) = serde_json::to_string_pretty(&self.0) {
            let _ = std::fs::write(path, text);
        }
    }
}

fn mulch_launcher_trace(what: &str) {
    crate::trace::mark(&format!("updates: {what}"));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_processes_by_folder_not_by_prefix() {
        let processes = vec![
            (1, r"C:\Program Files\Epic Games\Launcher\Portal\Binaries\Win64\EpicGamesLauncher.exe".to_string()),
            (2, r"C:\Program Files\Epic Games\LauncherX\Other.exe".to_string()),
            (3, r"c:\program files\epic games\launcher\EpicWebHelper.exe".to_string()),
        ];
        let found = processes_in(&processes, Path::new(r"C:\Program Files\Epic Games\Launcher"));
        assert_eq!(found, vec![1, 3]);
    }

    #[test]
    fn only_busy_states_show_on_the_tile() {
        assert!(Status::Updating(Some(5)).is_busy());
        assert!(Status::Queued.is_busy());
        assert!(!Status::UpToDate.is_busy());
        assert!(!Status::KeptByLauncher("Epic Games").is_busy());
        assert_eq!(Status::Updating(Some(63)).short(), "Updating 63%");
    }
}
