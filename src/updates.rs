//! Keeps pinned games up to date while MulchLauncher runs, whatever launcher
//! they come from, and finds where each one is with its updates:
//!
//! - Steam: each pinned game gets Steam's own "High priority: always
//!   auto-update this game before others" setting, and Steam is kept running
//!   in the background, so it downloads their updates first. Steam keeps its
//!   own copy of that setting while it runs, so when it must change, Steam is
//!   closed (only while no Steam game is running), the setting is written,
//!   and Steam is started again in the background (`steam-auto-update.json`).
//! - Epic, EA, Ubisoft, GOG, Battle.net and Rockstar update installed games
//!   on their own while they run: their launcher is kept running, minimised.
//!   These launchers draw their pages in ways Windows UI Automation can't
//!   see, so nothing here can press their buttons. Instead:
//!   - Epic: while Epic is closed, a pinned game's own "Auto update" is
//!     turned on, and so are Epic's retry of cancelled updates and its
//!     switch for all games (`epic-auto-update.json`). Epic checks for
//!     updates when it starts, so it is restarted once after a game is
//!     pinned, only while no Epic game runs and no Epic window is open.
//!   - Battle.net: the code that turns on a game's `AutoUpdate` is off
//!     ([`BATTLENET_SETTINGS_WRITES`]) until its value format is verified.
//!   - Ubisoft: its `autoPatching` switch is turned on while Ubisoft Connect
//!     is closed (`ubisoft-auto-update.json`).
//! - Settings change only while their launcher is closed: a launcher that
//!   can't be seen for sure counts as running. Unpinning puts the earlier
//!   values back when the launcher next closes; nothing is restarted for it.
//! - The status comes from each launcher's files, logs and public version
//!   lists (see each crate's `updates` module).
//! - Xbox games: the Microsoft Store updates them. Its install queue shows
//!   their progress. MulchLauncher also asks it to update a pinned game now
//!   (`skip_store_updates` in the settings turns it off).
//!
//! A pass ([`Updater::check`]) blocks (closing Steam can take a minute), so
//! run it off the UI thread. Network requests run on threads of their own.

use mulch_core::{Action, Game, Launcher, Platform};
use mulch_history::Process;
use mulch_steam::updates as steam;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Where a pinned game is with its updates.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    /// Checking for the first time.
    Checking,
    UpToDate,
    /// Downloading or installing an update, with how far it is when known.
    Updating(Option<u8>),
    /// Its launcher has an update for it, not started yet.
    UpdateAvailable(&'static str),
    /// Its launcher said at its last start that an update was waiting
    /// (Rockstar logs this only when it starts).
    UpdateAtLastStart(&'static str),
    /// Steam must restart to put it first, and a Steam game is running.
    WaitingForGame,
    /// Steam doesn't list it (any more).
    NotInSteam,
    /// Its launcher is running and updates it.
    KeptByLauncher(&'static str),
    /// Its launcher is running and updates it, and last updated it at this
    /// time (Unix seconds).
    UpdatedAt(&'static str, u64),
    /// Its launcher's own auto update is off for it, and the launcher runs,
    /// so the setting can't be changed until the launcher closes.
    AutoUpdateOff(&'static str),
    /// Its launcher's automatic updates are off, in a setting that
    /// MulchLauncher doesn't change: the user must turn them on.
    TurnOnAutoUpdate(&'static str),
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
            Status::UpdateAvailable(name) => format!("Update waiting in {name}"),
            Status::UpdateAtLastStart(name) => format!("Update waiting in {name}, at the last {name} start"),
            Status::WaitingForGame => "Steam will put it first when your game closes".into(),
            Status::NotInSteam => "Steam doesn't list it".into(),
            Status::KeptByLauncher(name) => format!("{name} is running and keeps it up to date"),
            Status::UpdatedAt(name, when) => {
                format!(
                    "{name} is running and keeps it up to date. Updated {}",
                    ago(*when, mulch_core::files::unix_now())
                )
            }
            Status::StartingLauncher(name) => format!("Starting {name} to update it"),
            Status::AutoUpdateOff(name) => {
                format!("Auto update is off for it in {name}. MulchLauncher turns it on when {name} next closes")
            }
            Status::TurnOnAutoUpdate(name) => {
                format!("Automatic game updates are off in {name}. Turn them on in {name}'s settings")
            }
            Status::NoLauncher => "Its launcher isn't installed".into(),
            Status::Store => "The Microsoft Store keeps it up to date".into(),
            Status::Manual => "Games added by hand can't be updated from here".into(),
        }
    }

    /// Worth showing on the tile itself (the rest shows on hover).
    pub fn is_busy(&self) -> bool {
        matches!(
            self,
            Status::Updating(_) | Status::UpdateAvailable(_) | Status::UpdateAtLastStart(_) | Status::WaitingForGame
        )
    }

    /// A short form for the tile.
    pub fn short(&self) -> String {
        match self {
            Status::Updating(Some(percent)) => format!("Updating {percent}%"),
            Status::Updating(None) => "Updating".into(),
            Status::UpdateAvailable(_) | Status::UpdateAtLastStart(_) => "Update waiting".into(),
            Status::WaitingForGame => "Update after game".into(),
            other => other.label(),
        }
    }
}

/// How long ago `when` was, from `now` (both Unix seconds).
fn ago(when: u64, now: u64) -> String {
    let seconds = now.saturating_sub(when);
    match seconds {
        0..3_600 => "less than an hour ago".into(),
        3_600..7_200 => "1 hour ago".into(),
        7_200..86_400 => format!("{} hours ago", seconds / 3_600),
        86_400..172_800 => "1 day ago".into(),
        _ => format!("{} days ago", seconds / 86_400),
    }
}

/// How often to check while there are pinned games.
pub const CHECK_INTERVAL: Duration = Duration::from_secs(60);
/// Steam is restarted at most this often, in case something keeps undoing the setting.
const STEAM_RESTART_GAP: Duration = Duration::from_secs(10 * 60);
/// A launcher (Steam too) closed by the user is started again after this long.
const LAUNCHER_START_GAP: Duration = Duration::from_secs(10 * 60);
/// A launcher started from here that is gone again within this time
/// doubles the wait before the next start.
const LAUNCHER_STAY_UP: Duration = Duration::from_secs(2 * 60);
/// The longest wait between starts of a launcher that keeps closing.
const LAUNCHER_MAX_GAP: Duration = Duration::from_secs(6 * 60 * 60);
/// How long Steam gets to close.
const STEAM_EXIT_WAIT: Duration = Duration::from_secs(90);
/// How long after starting a launcher its windows are minimised as they open.
const MINIMISE_FOR: Duration = Duration::from_secs(90);
/// How often the minimiser lists the processes again.
const MINIMISE_PROCESS_REFRESH: Duration = Duration::from_secs(2);
/// A Steam write that failed, or that Steam undid, gets no Steam restart for this long.
const STEAM_WRITE_BACK_OFF: Duration = Duration::from_secs(6 * 60 * 60);
/// Epic is restarted at most this often.
const EPIC_RESTART_GAP: Duration = Duration::from_secs(10 * 60);
/// No Epic restart this soon after an Epic game was seen running.
const EPIC_GAME_QUIET: Duration = Duration::from_secs(5 * 60);
/// How long Epic gets to close.
const EPIC_EXIT_WAIT: Duration = Duration::from_secs(30);
/// After Epic didn't close, no restart is tried for this long.
const EPIC_GIVE_UP: Duration = Duration::from_secs(6 * 60 * 60);
/// How long a launcher that the user restarts gets to close, first when
/// asked and then when forced.
const LAUNCHER_CLOSE_WAIT: Duration = Duration::from_secs(15);
/// Epic's program, as `taskkill` names it.
const EPIC_PROCESS: &str = "EpicGamesLauncher.exe";
/// Public version lists are asked again after this long.
const REMOTE_GAP: Duration = Duration::from_secs(30 * 60);
/// The Store is asked to update a game at most this often.
const STORE_UPDATE_GAP: Duration = Duration::from_secs(6 * 60 * 60);
/// Battle.net's `AutoUpdate` value format is not verified: no write until it is.
const BATTLENET_SETTINGS_WRITES: bool = false;

/// A launcher started from here.
#[derive(Clone, Copy, Debug)]
struct Launch {
    at: Instant,
    /// How long to wait before starting it again.
    gap: Duration,
    /// When it was last seen running after that start.
    last_up: Option<Instant>,
}

impl Launch {
    /// The wait after the next start: double when this start didn't stay up
    /// (gone, or never seen, within 2 minutes), else the normal wait.
    fn next_gap(&self) -> Duration {
        let short = self.last_up.is_none_or(|up| up.duration_since(self.at) < LAUNCHER_STAY_UP);
        if short { (self.gap * 2).min(LAUNCHER_MAX_GAP) } else { LAUNCHER_START_GAP }
    }
}

/// Steam writes that didn't work, so that Steam is not restarted again and
/// again for them.
#[derive(Default)]
struct SteamWrites {
    /// Apps written since Steam last ran: Steam can still undo them.
    written: BTreeSet<String>,
    /// When a write failed, or Steam undid it, by app.
    failed: HashMap<String, Instant>,
}

impl SteamWrites {
    /// No Steam restart for the app: a write for it failed in the last 6 hours.
    fn blocked(&self, app: &str, now: Instant) -> bool {
        self.failed.get(app).is_some_and(|at| now.saturating_duration_since(*at) < STEAM_WRITE_BACK_OFF)
    }

    fn wrote(&mut self, app: &str, ok: bool, now: Instant) {
        if ok {
            self.written.insert(app.to_string());
        } else {
            self.failed.insert(app.to_string(), now);
        }
    }

    /// After a write, while Steam runs: whether Steam kept the value.
    fn seen(&mut self, app: &str, kept: bool, now: Instant) {
        if self.written.remove(app) && !kept {
            self.failed.insert(app.to_string(), now);
        }
    }
}

/// Whether the user can be disturbed: Windows says it accepts
/// notifications (no full-screen app, game, presentation or quiet time).
/// An error counts as busy.
fn accepts_notifications(
    state: windows::core::Result<windows::Win32::UI::Shell::QUERY_USER_NOTIFICATION_STATE>,
) -> bool {
    state.is_ok_and(|state| state == windows::Win32::UI::Shell::QUNS_ACCEPTS_NOTIFICATIONS)
}

fn user_is_free() -> bool {
    accepts_notifications(unsafe { windows::Win32::UI::Shell::SHQueryUserNotificationState() })
}

/// The test of whether a launcher can be started or restarted now (a
/// function, so that tests can replace it).
struct Quiet(fn() -> bool);

impl Default for Quiet {
    fn default() -> Self {
        Self(user_is_free)
    }
}

#[derive(Default)]
pub struct Updater {
    last_steam_restart: Option<Instant>,
    /// The last start of Steam from here.
    steam_launch: Option<Launch>,
    steam_writes: SteamWrites,
    /// Whether the user can be disturbed (see [`user_is_free`]).
    quiet: Quiet,
    /// The other launchers started from here, by their program.
    launches: HashMap<PathBuf, Launch>,
    /// Pinned Epic games at the last pass (`None` before the first pass).
    epic_seen: Option<BTreeSet<String>>,
    /// A game was pinned since: restart Epic once, so that it checks for updates.
    epic_restart_due: bool,
    last_epic_restart: Option<Instant>,
    /// Epic didn't close when asked: no restart until then.
    epic_blocked_until: Option<Instant>,
    /// When a program from an Epic game's folder was last seen running.
    epic_game_seen: Option<Instant>,
    /// Newest Battle.net builds, by region and product.
    battlenet_builds: Remote<mulch_battlenet::updates::Latest>,
    /// Public main-branch GOG builds, newest first, by product id.
    gog_builds: Remote<Vec<String>>,
    /// Ask the Microsoft Store to update pinned Xbox games now (off by
    /// default: not tested yet). Set from the settings before each pass.
    pub store_updates: bool,
    /// The Store refused to update a game for MulchLauncher: don't ask again.
    store_denied: bool,
    /// When the Store was last asked to update each game.
    store_asked: HashMap<String, Instant>,
}

/// What one pass knows besides the games.
struct Pass<'a> {
    off: Off,
    epic: &'a mulch_epic::updates::Snapshot,
}

impl Updater {
    /// One pass: makes sure each pinned game will be updated, and returns
    /// where each is (by game id).
    ///
    /// `pinned` holds the pinned games that this scan found; `pinned_ids`
    /// holds every pinned id. A pinned game that the scan missed keeps its
    /// settings: nothing is raised or put back for it.
    pub fn check(&mut self, pinned: &[Game], pinned_ids: &[String], launchers: &[Launcher]) -> HashMap<String, Status> {
        let mut statuses = HashMap::new();
        let mut table = mulch_history::process_table();
        let epic = mulch_epic::updates::Snapshot::load();
        let may_start = self.may_start(pinned, table.as_deref(), &epic);
        let steam_ids: Vec<(&str, &str)> = pinned
            .iter()
            .filter(|g| g.platform == Platform::Steam)
            .filter_map(|g| Some((g.id.as_str(), g.id.strip_prefix("steam:")?)))
            .collect();
        self.check_steam(&steam_ids, pinned_ids, table.as_deref(), may_start, &mut statuses);
        if self.check_epic_now(pinned_ids, launchers, table.as_deref(), &epic, may_start) {
            table = mulch_history::process_table();
        }
        let pass = Pass {
            off: Off {
                epic: check_epic(pinned, pinned_ids, launchers, &epic),
                battlenet: check_battlenet(pinned, pinned_ids),
                ubisoft: check_ubisoft(pinned, pinned_ids, launchers),
            },
            epic: &epic,
        };

        for game in pinned {
            let status = match game.platform {
                Platform::Steam => continue,
                Platform::Xbox => self.store_status(game, table.as_deref()),
                Platform::Manual => Status::Manual,
                platform => match self.keep_running(platform, launchers, table.as_deref(), may_start) {
                    Status::NoLauncher => Status::NoLauncher,
                    base => self.detail(game, &base, &pass).unwrap_or(base),
                },
            };
            statuses.insert(game.id.clone(), status);
        }
        statuses
    }

    /// Whether a launcher can be started or restarted now: the user is not
    /// in a full-screen app or game, and no pinned game runs.
    fn may_start(&self, pinned: &[Game], table: Option<&[Process]>, epic: &mulch_epic::updates::Snapshot) -> bool {
        let epic_programs = epic.launch_programs();
        let playing = pinned.iter().any(|game| {
            let mut dirs = game.process_dirs.clone();
            dirs.extend(game.install_dir.clone());
            let names = match game.platform {
                Platform::Epic => epic_programs.clone(),
                Platform::Xbox => xbox_programs(game),
                _ => Vec::new(),
            };
            game_runs(table, &dirs, &names)
        });
        !playing && (self.quiet.0)()
    }

    fn check_steam(
        &mut self,
        pinned: &[(&str, &str)],
        pinned_ids: &[String],
        table: Option<&[Process]>,
        may_start: bool,
        statuses: &mut HashMap<String, Status>,
    ) {
        const BACKUP: &str = "steam-auto-update.json";
        let backup = load_backup(BACKUP, parse_json::<BTreeMap<String, String>>);
        let unpinned: Vec<String> = match &backup {
            Ok(backup) => unpinned_keys(backup.keys(), pinned_ids, "steam:"),
            Err(_) => Vec::new(),
        };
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

        let mut running = launcher_running(table, Platform::Steam, None, true);
        let now = Instant::now();
        // Writes that Steam undid while it ran.
        if running {
            for (_, app, manifest) in &manifests {
                let kept = manifest.as_deref().is_some_and(|m| !needs_priority(m));
                self.steam_writes.seen(app, kept, now);
            }
        }
        // Only apps whose writes didn't fail lately are worth a restart.
        let worth_restart = to_raise.iter().any(|(app, _)| !self.steam_writes.blocked(app, now));
        let updating =
            manifests.iter().any(|(_, _, m)| m.as_deref().and_then(steam::read_state).is_some_and(|s| s.updating()));
        let mut waiting_for_game = false;
        // A backup that can't be read: change nothing, and keep the file.
        if let Ok(mut backup) = backup
            && (!to_raise.is_empty() || (!unpinned.is_empty() && !running))
        {
            let can_write = if !running {
                true
            } else if !worth_restart {
                // Only settings to put back (that waits for Steam to close), or
                // only writes that failed in the last 6 hours.
                false
            } else if steam::running_app_id().is_some() {
                waiting_for_game = true;
                false
            } else if updating
                || !may_start
                || has_open_window(table, Platform::Steam)
                || self.last_steam_restart.is_some_and(|at| at.elapsed() < STEAM_RESTART_GAP)
            {
                // Steam downloads, the user is busy or has Steam open: no restart now.
                false
            } else {
                // Close Steam, so it doesn't write its own copy back over ours.
                self.last_steam_restart = Some(Instant::now());
                mulch_launcher_trace("closing Steam to put pinned games first");
                let _ = Command::new(&exe).arg("-shutdown").spawn();
                let started = Instant::now();
                while started.elapsed() < STEAM_EXIT_WAIT && !launcher_closed_now(Platform::Steam, None) {
                    std::thread::sleep(Duration::from_secs(1));
                }
                running = !launcher_closed_now(Platform::Steam, None);
                !running
            };
            if can_write {
                for (app, manifest) in &to_raise {
                    if !launcher_closed_now(Platform::Steam, None) {
                        break;
                    }
                    let earlier = steam::read_state(manifest).and_then(|s| s.auto_update);
                    // An error also covers a manifest with no AppState to change.
                    let result = steam::set_auto_update(manifest, steam::HIGH_PRIORITY);
                    self.steam_writes.wrote(app, result.is_ok(), Instant::now());
                    match result {
                        Ok(()) => {
                            backup
                                .entry(app.to_string())
                                .or_insert_with(|| earlier.unwrap_or_else(|| steam::ALWAYS.into()));
                        }
                        Err(error) => mulch_launcher_trace(&format!("Steam priority for {app}: {error}")),
                    }
                }
                restore_each(&mut backup, unpinned, |app, earlier| match steam::manifest(app) {
                    // Uninstalled: nothing to put back.
                    None => true,
                    Some(manifest) => {
                        launcher_closed_now(Platform::Steam, None) && steam::set_auto_update(&manifest, earlier).is_ok()
                    }
                });
                save_backup(BACKUP, &backup, backup.is_empty());
            }
        }

        // Steam only downloads while it runs. Like the other launchers, a
        // Steam that keeps closing soon after a start waits longer each time.
        if running {
            if let Some(launch) = &mut self.steam_launch {
                launch.last_up = Some(now);
                if now.duration_since(launch.at) >= LAUNCHER_STAY_UP {
                    launch.gap = LAUNCHER_START_GAP;
                }
            }
        } else if !pinned.is_empty() && may_start {
            let our_restart = self.last_steam_restart.is_some_and(|at| at.elapsed() < STEAM_EXIT_WAIT * 2);
            let waiting = self.steam_launch.is_some_and(|l| l.at.elapsed() < l.gap);
            if our_restart || !waiting {
                let gap = match self.steam_launch {
                    Some(launch) if !our_restart => launch.next_gap(),
                    _ => LAUNCHER_START_GAP,
                };
                mulch_launcher_trace("starting Steam in the background");
                if Command::new(&exe).arg("-silent").spawn().is_ok() {
                    self.steam_launch = Some(Launch { at: Instant::now(), gap, last_up: None });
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
                Some(state) if state.update_waiting() => Status::UpdateAvailable("Steam"),
                Some(_) => Status::UpToDate,
            };
            statuses.insert(game.to_string(), status);
        }
    }

    /// Makes sure the launcher for `platform` runs (minimised), as it updates
    /// its games itself while running. A launcher that keeps closing soon
    /// after it starts waits longer each time (up to 6 hours). Nothing is
    /// started unless `may_start` (see [`Updater::may_start`]).
    fn keep_running(
        &mut self,
        platform: Platform,
        launchers: &[Launcher],
        table: Option<&[Process]>,
        may_start: bool,
    ) -> Status {
        let Some(launcher) = launchers.iter().find(|l| l.platform == Some(platform)) else {
            return Status::NoLauncher;
        };
        let Action::Exe { path, .. } = &launcher.open else { return Status::NoLauncher };
        let Some(folder) = path.parent() else { return Status::NoLauncher };
        let launch = self.launches.get_mut(path);
        if launcher_running(table, platform, Some(folder), false) {
            if let Some(launch) = launch {
                let now = Instant::now();
                launch.last_up = Some(now);
                if now.duration_since(launch.at) >= LAUNCHER_STAY_UP {
                    launch.gap = LAUNCHER_START_GAP;
                }
            }
            return Status::KeptByLauncher(launcher.name);
        }
        if !may_start || launch.as_ref().is_some_and(|l| l.at.elapsed() < l.gap) {
            return Status::StartingLauncher(launcher.name);
        }
        let gap = launch.map(|l| l.next_gap()).unwrap_or(LAUNCHER_START_GAP);
        mulch_launcher_trace(&format!("starting {} in the background (next try after {gap:?})", launcher.name));
        let mut command = Command::new(path);
        command.args(background_args(platform));
        command.current_dir(folder);
        if command.spawn().is_err() {
            return Status::NoLauncher;
        }
        self.launches.insert(path.clone(), Launch { at: Instant::now(), gap, last_up: None });
        let folder = folder.to_path_buf();
        std::thread::spawn(move || minimise_launcher_windows(platform, &folder, MINIMISE_FOR));
        Status::StartingLauncher(launcher.name)
    }

    /// What the game's launcher says about it, when it says more than
    /// `base` (the launcher runs, or is starting).
    fn detail(&self, game: &Game, base: &Status, pass: &Pass) -> Option<Status> {
        let (Status::KeptByLauncher(name) | Status::StartingLauncher(name)) = *base else { return None };
        let dir = game.install_dir.as_deref();
        match game.platform {
            Platform::Epic => {
                if pass.off.epic.contains(&game.id) {
                    return Some(Status::AutoUpdateOff(name));
                }
                let state = pass.epic.update_state(game.id.strip_prefix("epic:")?)?;
                if state.updating {
                    Some(Status::Updating(state.percent))
                } else if matches!(base, Status::KeptByLauncher(_)) {
                    state.last_updated.map(|when| Status::UpdatedAt(name, when))
                } else {
                    None
                }
            }
            Platform::BattleNet => {
                if pass.off.battlenet.contains(&game.id) {
                    return Some(Status::AutoUpdateOff(name));
                }
                self.battlenet_needs_update(dir?).then_some(Status::UpdateAvailable(name))
            }
            Platform::Ea => {
                use mulch_ea::updates as ea;
                match ea::game_status(dir?) {
                    // From the rotated-out log only: unknown.
                    Some(status) if status.old => None,
                    Some(status) if status.updating => Some(Status::Updating(None)),
                    Some(status) if status.update_available => Some(Status::UpdateAvailable(name)),
                    _ => (ea::auto_games_update() == Some(false)).then_some(Status::TurnOnAutoUpdate(name)),
                }
            }
            Platform::Ubisoft => pass.off.ubisoft.then_some(Status::AutoUpdateOff(name)),
            Platform::Gog => {
                use mulch_gog::updates as gog;
                let id = game.id.strip_prefix("gog:")?;
                let installed = gog::installed_build(dir?, id)?;
                let product = id.to_string();
                let builds = self.gog_builds.get(id, move || gog::main_builds(&product))?;
                (gog::needs_update(&installed, &builds) == Some(true)).then_some(Status::UpdateAvailable(name))
            }
            Platform::Rockstar => {
                use mulch_rockstar::updates::{Progress, progress};
                (progress(&game.name, dir?) == Some(Progress::NeedsUpdate)).then_some(Status::UpdateAtLastStart(name))
            }
            _ => None,
        }
    }

    /// Whether Blizzard's version list has a newer build than the game in `dir`.
    fn battlenet_needs_update(&self, dir: &Path) -> bool {
        use mulch_battlenet::updates as battlenet;
        let Some(uid) = battlenet::uid_for(dir) else { return false };
        let Some(info) = battlenet::build_info(dir, &uid) else { return false };
        let (region, product) = (info.region.clone(), info.product.clone());
        let key = format!("{region}/{product}");
        self.battlenet_builds
            .get(&key, move || battlenet::latest(&region, &product))
            .is_some_and(|latest| info.needs_update(&latest))
    }

    /// The Microsoft Store's queue for an Xbox game. With `store_updates`
    /// on, also asks the Store to update it now and then.
    fn store_status(&mut self, game: &Game, table: Option<&[Process]>) -> Status {
        use mulch_xbox::updates::{self as store, StartError, StoreState};
        let Some(family) = game.id.strip_prefix("xbox:") else { return Status::Store };
        let playing = game_runs(table, &game.process_dirs, &xbox_programs(game));
        let asked_lately = self.store_asked.get(family).is_some_and(|at| at.elapsed() < STORE_UPDATE_GAP);
        if self.store_updates && !self.store_denied && !playing && !asked_lately {
            self.store_asked.insert(family.to_string(), Instant::now());
            match store::start_update(family) {
                Ok(started) => mulch_launcher_trace(&format!("Store update of {family}: item {started}")),
                Err(StartError::Denied) => {
                    mulch_launcher_trace("the Store refused to update games for MulchLauncher; not asking again");
                    self.store_denied = true;
                }
                Err(error) => mulch_launcher_trace(&format!("Store update of {family}: {error:?}")),
            }
        }
        match store::state(family) {
            Some(StoreState::Updating(percent)) => Status::Updating(percent),
            Some(StoreState::Waiting) => Status::UpdateAvailable("the Microsoft Store"),
            None => Status::Store,
        }
    }

    /// Epic checks for updates when it starts. Restarts it (in the
    /// background) once after a game is pinned. Only when no Epic game runs
    /// or ran in the last 5 minutes, no Epic window is open, and Epic
    /// updates nothing. Returns whether Epic was closed (it is started again
    /// later in the pass).
    fn check_epic_now(
        &mut self,
        pinned_ids: &[String],
        launchers: &[Launcher],
        table: Option<&[Process]>,
        epic: &mulch_epic::updates::Snapshot,
        may_start: bool,
    ) -> bool {
        // A path that Windows hides counts by the program's name.
        if game_runs(table, &epic.install_locations(), &epic.launch_programs()) {
            self.epic_game_seen = Some(Instant::now());
        }
        self.track_epic_pins(pinned_ids);
        let Some(exe) = launcher_exe(launchers, Platform::Epic) else { return false };
        let now = Instant::now();
        let blocked = self.epic_blocked_until.is_some_and(|until| now < until)
            || self.last_epic_restart.is_some_and(|at| at.elapsed() < EPIC_RESTART_GAP);
        if !self.epic_restart_due || blocked || table.is_none() || !may_start {
            return false;
        }
        if !launcher_running(table, Platform::Epic, None, false) {
            // Epic is closed: it checks when it is started (later in this pass).
            self.epic_restart_due = false;
            return false;
        }
        let game_lately = self.epic_game_seen.is_some_and(|at| at.elapsed() < EPIC_GAME_QUIET);
        if game_lately || epic.any_updating() || has_open_window(table, Platform::Epic) {
            return false;
        }
        self.last_epic_restart = Some(now);
        mulch_launcher_trace("closing Epic, so that it checks for updates when it starts again");
        // Asked once per pin, whatever the result.
        self.epic_restart_due = false;
        if !close_epic() {
            mulch_launcher_trace("Epic didn't close: no restart for 6 hours");
            self.epic_blocked_until = Some(Instant::now() + EPIC_GIVE_UP);
            return false;
        }
        // So that keep_running starts it again at once.
        self.launches.remove(&exe);
        true
    }

    /// The user asked to restart the launcher for `platform`, so that its
    /// auto update can be turned on (only possible while it is closed).
    /// Refuses while one of its `games` runs, or while Epic downloads. Closes
    /// the launcher (by force if it doesn't close), then does one pass, which
    /// turns the setting on and starts the launcher again.
    pub fn restart_launcher(
        &mut self,
        platform: Platform,
        games: &[Game],
        pinned: &[Game],
        pinned_ids: &[String],
        launchers: &[Launcher],
    ) -> Result<HashMap<String, Status>, String> {
        if !matches!(platform, Platform::Epic | Platform::Ubisoft) {
            return Err("MulchLauncher can't change this launcher's settings".into());
        }
        let exe = launcher_exe(launchers, platform).ok_or("its program wasn't found")?;
        let table = mulch_history::process_table().ok_or("the running programs can't be listed")?;
        let epic = mulch_epic::updates::Snapshot::load();
        let names = if platform == Platform::Epic { epic.launch_programs() } else { Vec::new() };
        for game in games.iter().filter(|g| g.platform == platform) {
            let mut dirs = game.process_dirs.clone();
            dirs.extend(game.install_dir.clone());
            if game_runs(Some(&table), &dirs, &names) {
                return Err(format!("{} is running. Close it, then try again", game.name));
            }
        }
        if platform == Platform::Epic && epic.any_updating() {
            return Err("Epic is downloading. Try again when the download is done".into());
        }
        mulch_launcher_trace(&format!("closing the launcher for {platform:?}, as the user asked"));
        if !close_launcher(platform, &exe) {
            return Err("it didn't close".into());
        }
        // Start it again in this pass, and don't restart Epic again for this pin.
        self.launches.remove(&exe);
        if platform == Platform::Epic {
            self.last_epic_restart = Some(Instant::now());
            self.epic_restart_due = false;
        }
        Ok(self.check(pinned, pinned_ids, launchers))
    }

    /// Notes the pinned Epic ids, and that a restart is due when one is new.
    /// Ids, not scanned games: a pinned game that a scan missed and then
    /// finds again is not a new pin.
    fn track_epic_pins(&mut self, pinned_ids: &[String]) {
        let apps: BTreeSet<String> = pinned_ids.iter().filter(|id| id.starts_with("epic:")).cloned().collect();
        let Some(seen) = &self.epic_seen else {
            // The first pass: Epic started with Windows or starts now, which is a check.
            self.epic_seen = Some(apps);
            return;
        };
        if apps.iter().any(|app| !seen.contains(app)) {
            self.epic_restart_due = true;
        }
        if apps.is_empty() {
            self.epic_restart_due = false;
        }
        self.epic_seen = Some(apps);
    }
}

/// The keys of a backup (`<key>` for game `<prefix><key>`) whose game is
/// not pinned. A pinned game that this scan missed is not "unpinned".
fn unpinned_keys<'a>(keys: impl IntoIterator<Item = &'a String>, pinned_ids: &[String], prefix: &str) -> Vec<String> {
    keys.into_iter().filter(|key| !pinned_ids.iter().any(|id| *id == format!("{prefix}{key}"))).cloned().collect()
}

/// Whether a program of a game runs: by folder, or (when Windows hides the
/// path) by one of the game's program names.
fn game_runs(table: Option<&[Process]>, dirs: &[PathBuf], names: &[String]) -> bool {
    table.unwrap_or_default().iter().any(|process| match &process.path {
        Some(path) => dirs.iter().any(|dir| under(path, dir)),
        None => names.iter().any(|name| name.eq_ignore_ascii_case(&process.name)),
    })
}

/// The program names in an Xbox game's package manifest.
fn xbox_programs(game: &Game) -> Vec<String> {
    let mut dirs = game.process_dirs.clone();
    dirs.extend(game.install_dir.clone());
    dirs.iter().map(|dir| mulch_xbox::executable_names(dir)).find(|names| !names.is_empty()).unwrap_or_default()
}

/// Pinned games whose launcher's auto update is still off (MulchLauncher
/// turns it on when the launcher closes).
struct Off {
    epic: Vec<String>,
    battlenet: Vec<String>,
    /// Ubisoft's switch is for all games.
    ubisoft: bool,
}

/// Asks Epic to close (as its window's close button does) and waits up to
/// 30 seconds. Never forces it. Returns whether it closed.
fn close_epic() -> bool {
    let _ = hidden_command("taskkill").args(["/IM", EPIC_PROCESS]).status();
    let started = Instant::now();
    while started.elapsed() < EPIC_EXIT_WAIT {
        if launcher_closed_now(Platform::Epic, None) {
            return true;
        }
        std::thread::sleep(Duration::from_secs(1));
    }
    launcher_closed_now(Platform::Epic, None)
}

/// Closes the launcher for `platform`, as the user asked: first as its
/// window's close button does, then (Epic only hides in the tray) by force,
/// with the programs that it started. Returns whether it closed.
fn close_launcher(platform: Platform, exe: &Path) -> bool {
    let programs: Vec<&str> = launcher_programs(platform).iter().chain(settings_writers(platform)).copied().collect();
    let closed = || launcher_closed_now(platform, Some(exe));
    let wait = |how_long: Duration| {
        let started = Instant::now();
        while started.elapsed() < how_long {
            if closed() {
                return true;
            }
            std::thread::sleep(Duration::from_secs(1));
        }
        closed()
    };
    for program in &programs {
        let _ = hidden_command("taskkill").args(["/IM", program]).status();
    }
    if wait(LAUNCHER_CLOSE_WAIT) {
        return true;
    }
    mulch_launcher_trace("the launcher didn't close when asked: closing it by force");
    for program in &programs {
        let _ = hidden_command("taskkill").args(["/F", "/T", "/IM", program]).status();
    }
    wait(LAUNCHER_CLOSE_WAIT)
}

/// A console program that shows no window.
fn hidden_command(program: &str) -> Command {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let mut command = Command::new(program);
    command.creation_flags(CREATE_NO_WINDOW);
    command
}

/// Turns on Epic's own auto update for pinned Epic games, and puts it back
/// for games unpinned since, while Epic is closed. Also turns on Epic's
/// retry of cancelled updates (and its switch for all games, when that is
/// off) while an Epic game is pinned. Returns the pinned games whose auto
/// update is still off.
fn check_epic(
    pinned: &[Game],
    pinned_ids: &[String],
    launchers: &[Launcher],
    epic: &mulch_epic::updates::Snapshot,
) -> Vec<String> {
    use mulch_epic::updates as epic_files;
    let apps: Vec<(&str, &str)> = pinned
        .iter()
        .filter(|g| g.platform == Platform::Epic)
        .filter_map(|g| Some((g.id.as_str(), g.id.strip_prefix("epic:")?)))
        .collect();
    let still_off = || apps.iter().filter(|(_, app)| epic.is_off(app)).map(|(id, _)| id.to_string()).collect();
    let Ok(mut backup) = load_backup(EpicBackup::FILE, parse_epic_backup) else { return still_off() };
    if apps.is_empty() && backup.is_empty() {
        return Vec::new();
    }
    let exe = launcher_exe(launchers, Platform::Epic);
    let closed = || launcher_closed_now(Platform::Epic, exe.as_deref());
    let mut off = Vec::new();
    for (id, app) in &apps {
        if !epic.is_off(app) {
            continue;
        }
        let Some(section) = epic.section_for(app) else { continue };
        match closed().then(|| epic_files::set(app, &section, true)) {
            Some(Ok(())) => {
                backup.games.insert(app.to_string(), section);
            }
            Some(Err(error)) => {
                mulch_launcher_trace(&format!("Epic auto update for {app}: {error}"));
                off.push(id.to_string());
            }
            None => off.push(id.to_string()),
        }
    }
    let unpinned = unpinned_keys(backup.games.keys(), pinned_ids, "epic:");
    restore_each(&mut backup.games, unpinned, |app, section| {
        // The earlier format kept no section, and the earlier code set the
        // key in every section that had it: put it back in all of them.
        let sections = if section.is_empty() { epic.sections_with(app) } else { vec![section.clone()] };
        sections.iter().all(|section| {
            closed()
                && match epic_files::set(app, section, false) {
                    Ok(()) => true,
                    // Epic no longer lists the game: nothing to put back.
                    Err(error) => error.kind() == std::io::ErrorKind::NotFound,
                }
        })
    });
    if !apps.is_empty() {
        let sections: BTreeSet<String> = apps.iter().filter_map(|(_, app)| epic.section_for(app)).collect();
        for section in sections {
            turn_on_epic_settings(epic, &section, &mut backup, &closed);
        }
    } else if !pinned_ids.iter().any(|id| id.starts_with("epic:")) {
        for (section, settings) in backup.settings.iter_mut() {
            let keys: Vec<String> = settings.keys().cloned().collect();
            restore_each(settings, keys, |key, earlier| {
                closed() && epic_files::set_account_setting(section, key, earlier.as_deref()).is_ok()
            });
        }
        backup.settings.retain(|_, settings| !settings.is_empty());
    }
    save_backup(EpicBackup::FILE, &backup, backup.is_empty());
    off
}

/// Turns on `Allow_RetryCanceledUpdates` in `section`, and
/// `Allow_AutoUpdate` when it is there and off, keeping the earlier values
/// in `backup`. Only while Epic is closed.
fn turn_on_epic_settings(
    epic: &mulch_epic::updates::Snapshot,
    section: &str,
    backup: &mut EpicBackup,
    closed: &impl Fn() -> bool,
) {
    use mulch_epic::updates as epic_files;
    for key in [epic_files::RETRY_CANCELED, epic_files::AUTO_UPDATE] {
        let value = epic.setting(section, key);
        let wanted = match key {
            epic_files::RETRY_CANCELED => !value.as_deref().is_some_and(|v| v.eq_ignore_ascii_case("true")),
            _ => value.as_deref().is_some_and(|v| v.eq_ignore_ascii_case("false")),
        };
        if !wanted || !closed() {
            continue;
        }
        match epic_files::set_account_setting(section, key, Some("True")) {
            Ok(()) => {
                backup.settings.entry(section.to_string()).or_default().entry(key.to_string()).or_insert(value);
            }
            Err(error) => mulch_launcher_trace(&format!("Epic: turning on {key}: {error}")),
        }
    }
}

/// What MulchLauncher changed in Epic's settings, to put back on unpin.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct EpicBackup {
    /// Games whose own auto update was turned on here, and the section of
    /// that change (empty in the earlier format).
    games: BTreeMap<String, String>,
    /// By section, the earlier values of the settings for all games (`None`:
    /// not in the file).
    settings: BTreeMap<String, BTreeMap<String, Option<String>>>,
}

impl EpicBackup {
    const FILE: &str = "epic-auto-update.json";

    fn is_empty(&self) -> bool {
        self.games.is_empty() && self.settings.is_empty()
    }
}

/// The backup, also in the earlier format: a list of games.
fn parse_epic_backup(text: &str) -> Option<EpicBackup> {
    serde_json::from_str(text).ok().or_else(|| {
        let games: Vec<String> = serde_json::from_str(text).ok()?;
        Some(EpicBackup { games: games.into_iter().map(|g| (g, String::new())).collect(), ..EpicBackup::default() })
    })
}

/// A game's change in Battle.net's config, to put back on unpin.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct BattlenetChange {
    /// The game's key in `Games`.
    key: String,
    /// `AutoUpdate` before the change.
    earlier: String,
}

/// Turns on Battle.net's auto update for pinned games whose `AutoUpdate` is
/// `"false"`, and puts it back for games unpinned since, while Battle.net is
/// closed. Off until the value format is verified
/// ([`BATTLENET_SETTINGS_WRITES`]). Returns the pinned games whose auto
/// update is still off.
fn check_battlenet(pinned: &[Game], pinned_ids: &[String]) -> Vec<String> {
    use mulch_battlenet::updates as battlenet;
    const FILE: &str = "battlenet-auto-update.json";
    if !BATTLENET_SETTINGS_WRITES {
        return Vec::new();
    }
    let Ok(mut backup) = load_backup(FILE, parse_json::<BTreeMap<String, BattlenetChange>>) else {
        return Vec::new();
    };
    let any_found = pinned.iter().any(|g| g.platform == Platform::BattleNet);
    if !any_found && backup.is_empty() {
        return Vec::new();
    }
    let closed = || launcher_closed_now(Platform::BattleNet, None);
    let mut off = Vec::new();
    for game in pinned.iter().filter(|g| g.platform == Platform::BattleNet) {
        let found =
            game.install_dir.as_deref().and_then(battlenet::uid_for).and_then(|uid| battlenet::auto_update(&uid));
        let Some((key, value)) = found else { continue };
        if value.as_deref() != Some("false") {
            continue;
        }
        match closed().then(|| battlenet::set_auto_update(&key, "false", "true")) {
            Some(Ok(true)) => {
                backup.insert(game.id.clone(), BattlenetChange { key, earlier: "false".into() });
            }
            Some(Ok(false)) => {}
            Some(Err(error)) => {
                mulch_launcher_trace(&format!("Battle.net auto update for {key}: {error}"));
                off.push(game.id.clone());
            }
            None => off.push(game.id.clone()),
        }
    }
    // Unpinned: not in the pinned ids (never "not found this pass").
    let unpinned: Vec<String> = backup.keys().filter(|id| !pinned_ids.contains(id)).cloned().collect();
    restore_each(&mut backup, unpinned, |_, change| {
        // Only if it is still the value set here (`Ok(false)`: it isn't any more).
        closed() && battlenet::set_auto_update(&change.key, "true", &change.earlier).is_ok()
    });
    save_backup(FILE, &backup, backup.is_empty());
    off
}

/// Turns on Ubisoft Connect's automatic game patches while a Ubisoft game is
/// pinned, and puts the earlier value back when none is, while Ubisoft
/// Connect is closed. Returns whether they are still off.
fn check_ubisoft(pinned: &[Game], pinned_ids: &[String], launchers: &[Launcher]) -> bool {
    use mulch_ubisoft::updates as ubisoft;
    const FILE: &str = "ubisoft-auto-update.json";
    // Turned on only for a pinned game that this scan found; put back only
    // when no Ubisoft id is pinned at all.
    let any_found = pinned.iter().any(|g| g.platform == Platform::Ubisoft);
    let any_pinned = any_found || pinned_ids.iter().any(|id| id.starts_with("ubisoft:"));
    let Ok(mut backup) = load_backup(FILE, parse_json::<Option<bool>>) else {
        return any_found && ubisoft::auto_patching() == Some(false);
    };
    if !any_pinned && backup.is_none() {
        return false;
    }
    let exe = launcher_exe(launchers, Platform::Ubisoft);
    let closed = || launcher_closed_now(Platform::Ubisoft, exe.as_deref());
    let current = ubisoft::auto_patching();
    let mut still_off = false;
    if any_found && current == Some(false) {
        match closed().then(|| ubisoft::set_auto_patching(true)) {
            Some(Ok(true)) => backup = Some(false),
            Some(Ok(false)) => {}
            Some(Err(error)) => {
                mulch_launcher_trace(&format!("Ubisoft auto patching: {error}"));
                still_off = true;
            }
            None => still_off = true,
        }
    } else if !any_pinned && let Some(earlier) = backup {
        let done = match ubisoft_restore(current) {
            UbisoftRestore::Keep => false,
            UbisoftRestore::Drop => true,
            UbisoftRestore::Write => closed() && ubisoft::set_auto_patching(earlier).is_ok(),
        };
        if done {
            backup = None;
        }
    }
    save_backup(FILE, &backup, backup.is_none());
    still_off
}

/// What to do with the Ubisoft backup once no Ubisoft game is pinned.
#[derive(Debug, PartialEq, Eq)]
enum UbisoftRestore {
    /// The switch is still on (as set here): put the earlier value back.
    Write,
    /// The switch is off again: nothing to put back.
    Drop,
    /// The value can't be read now: keep the backup for a later pass.
    Keep,
}

fn ubisoft_restore(current: Option<bool>) -> UbisoftRestore {
    match current {
        Some(true) => UbisoftRestore::Write,
        Some(false) => UbisoftRestore::Drop,
        None => UbisoftRestore::Keep,
    }
}

/// Puts back each entry in `keys` with `restore`, and removes it from `map`
/// only when `restore` says it worked.
fn restore_each<V>(map: &mut BTreeMap<String, V>, keys: Vec<String>, mut restore: impl FnMut(&str, &V) -> bool) {
    for key in keys {
        if let Some(value) = map.get(&key)
            && restore(&key, value)
        {
            map.remove(&key);
        }
    }
}

fn parse_json<T: DeserializeOwned>(text: &str) -> Option<T> {
    serde_json::from_str(text).ok()
}

fn backup_path(name: &str) -> Option<PathBuf> {
    mulch_core::paths::data_dir().map(|d| d.join(name))
}

/// A backup from the data folder: the default when there is none, an error
/// when the file is there but can't be read or understood. On an error,
/// change nothing for that launcher, and leave the file as it is.
fn load_backup<T: Default>(name: &str, parse: impl Fn(&str) -> Option<T>) -> Result<T, String> {
    let Some(path) = backup_path(name) else { return Ok(T::default()) };
    read_backup(&path, parse).inspect_err(|error| mulch_launcher_trace(error))
}

fn read_backup<T: Default>(path: &Path, parse: impl Fn(&str) -> Option<T>) -> Result<T, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => {
            parse(text.trim_start_matches('\u{feff}')).ok_or_else(|| format!("can't understand {}", path.display()))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(T::default()),
        Err(error) => Err(format!("can't read {}: {error}", path.display())),
    }
}

/// Writes a backup to the data folder, or removes it when `empty`.
fn save_backup(name: &str, value: &impl Serialize, empty: bool) {
    let Some(path) = backup_path(name) else { return };
    if let Err(error) = write_backup(&path, value, empty) {
        mulch_launcher_trace(&format!("saving {name}: {error}"));
    }
}

fn write_backup(path: &Path, value: &impl Serialize, empty: bool) -> std::io::Result<()> {
    if empty {
        return match std::fs::remove_file(path) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        };
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let text = serde_json::to_string_pretty(value).map_err(std::io::Error::other)?;
    mulch_core::files::replace_file(path, &text)
}

/// Answers from the network, by key, asked again after [`REMOTE_GAP`]. A
/// request runs on its own thread, so asking never waits: it gives the
/// last answer. A failed request keeps the last answer.
struct Remote<T>(Arc<Mutex<HashMap<String, RemoteEntry<T>>>>);

struct RemoteEntry<T> {
    asked: Option<Instant>,
    busy: bool,
    value: Option<T>,
}

impl<T> Default for Remote<T> {
    fn default() -> Self {
        Self(Arc::default())
    }
}

/// Ends a request: marks the entry free and keeps the answer, also when the
/// request panics.
struct RemoteDone<T> {
    map: Arc<Mutex<HashMap<String, RemoteEntry<T>>>>,
    key: String,
    answer: Option<T>,
}

impl<T> Drop for RemoteDone<T> {
    fn drop(&mut self) {
        let mut map = self.map.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = map.get_mut(&self.key) {
            entry.busy = false;
            if let Some(answer) = self.answer.take() {
                entry.value = Some(answer);
            }
        }
    }
}

impl<T: Clone + Send + 'static> Remote<T> {
    fn get(&self, key: &str, fetch: impl FnOnce() -> Option<T> + Send + 'static) -> Option<T> {
        let mut map = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let entry = map.entry(key.to_string()).or_insert(RemoteEntry { asked: None, busy: false, value: None });
        let stale = !entry.busy && entry.asked.is_none_or(|at| at.elapsed() >= REMOTE_GAP);
        let value = entry.value.clone();
        if !stale {
            return value;
        }
        entry.busy = true;
        entry.asked = Some(Instant::now());
        // The guard locks the map when it drops: release the lock first.
        drop(map);
        let done = RemoteDone { map: self.0.clone(), key: key.to_string(), answer: None };
        let spawned = std::thread::Builder::new().name("mulch-version-list".into()).spawn(move || {
            // The whole guard moves here, so it drops when this thread ends.
            let mut done = done;
            done.answer = fetch();
        });
        // If no thread starts, the closure (and with it the guard) drops
        // here, which frees the entry again.
        if let Err(error) = spawned {
            mulch_launcher_trace(&format!("no thread for {key}: {error}"));
        }
        value
    }
}

/// Arguments that start a launcher in the background, where it has them (it
/// uses the same ones when Windows starts it).
fn background_args(platform: Platform) -> &'static [&'static str] {
    match platform {
        Platform::Epic => &["-silent", "-launchcontext=boot"],
        Platform::Ea => &["-silent"],
        Platform::Gog => &["/launchViaAutoStart"],
        _ => &[],
    }
}

/// The file names of each launcher's own programs. The EA app's
/// background service is not one: it runs all the time, but EA updates
/// games only while the app runs.
fn launcher_programs(platform: Platform) -> &'static [&'static str] {
    match platform {
        Platform::Steam => &["steam.exe"],
        Platform::Epic => &[EPIC_PROCESS],
        Platform::Ubisoft => &["upc.exe", "UbisoftConnect.exe"],
        Platform::BattleNet => &["Battle.net.exe"],
        Platform::Ea => &["EADesktop.exe", "EALauncher.exe", "EALaunchHelper.exe"],
        Platform::Gog => &["GalaxyClient.exe"],
        Platform::Rockstar => &["Launcher.exe", "LauncherPatcher.exe"],
        _ => &[],
    }
}

/// Other programs that write the launcher's settings: they too must be closed.
fn settings_writers(platform: Platform) -> &'static [&'static str] {
    match platform {
        // The Blizzard Agent.
        Platform::BattleNet => &["Agent.exe"],
        _ => &[],
    }
}

/// Program names that other programs use too: they count only from the
/// launcher's own folder.
const COMMON_NAMES: &[&str] = &["Launcher.exe", "LauncherPatcher.exe"];

/// Whether `process` is one of the launcher's programs (`names`). A common
/// name counts from the launcher's `folder`; with `unknown_counts`, also
/// when its path or the folder is unknown.
fn is_launcher_process(process: &Process, names: &[&str], folder: Option<&Path>, unknown_counts: bool) -> bool {
    if !names.iter().any(|n| n.eq_ignore_ascii_case(&process.name)) {
        return false;
    }
    if !COMMON_NAMES.iter().any(|n| n.eq_ignore_ascii_case(&process.name)) {
        return true;
    }
    match (&process.path, folder) {
        (Some(path), Some(folder)) => under(path, folder),
        _ => unknown_counts,
    }
}

/// Whether the launcher for `platform` runs. With `for_writes`, also the
/// other programs that write its settings. When the processes can't be
/// listed (`table` is `None`), the launcher counts as running.
fn launcher_running(table: Option<&[Process]>, platform: Platform, folder: Option<&Path>, for_writes: bool) -> bool {
    let Some(table) = table else { return true };
    let mut names: Vec<&str> = launcher_programs(platform).to_vec();
    if for_writes {
        names.extend_from_slice(settings_writers(platform));
    }
    table.iter().any(|process| is_launcher_process(process, &names, folder, true))
}

/// Whether the launcher and its settings writers are closed, from a process
/// list taken now (just before a settings write). Unknown counts as running.
fn launcher_closed_now(platform: Platform, exe: Option<&Path>) -> bool {
    !launcher_running(mulch_history::process_table().as_deref(), platform, exe.and_then(Path::parent), true)
}

/// The program that opens the launcher for `platform`.
fn launcher_exe(launchers: &[Launcher], platform: Platform) -> Option<PathBuf> {
    launchers.iter().find(|l| l.platform == Some(platform)).and_then(|l| match &l.open {
        Action::Exe { path, .. } => Some(path.clone()),
        _ => None,
    })
}

/// Whether `path` is in `folder` (or below it).
fn under(path: &str, folder: &Path) -> bool {
    let folder = format!("{}\\", folder.to_string_lossy().trim_end_matches('\\')).to_lowercase();
    path.to_lowercase().starts_with(&folder)
}

/// Visible top-level windows: handle, process id, and whether minimised.
fn top_windows() -> Vec<(isize, u32, bool)> {
    use windows::Win32::Foundation::{HWND, LPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GW_OWNER, GetWindow, GetWindowThreadProcessId, IsIconic, IsWindowVisible,
    };
    use windows::core::BOOL;

    unsafe extern "system" fn collect(hwnd: HWND, list: LPARAM) -> BOOL {
        let list = unsafe { &mut *(list.0 as *mut Vec<(isize, u32, bool)>) };
        let mut pid = 0;
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        let top_level = unsafe { GetWindow(hwnd, GW_OWNER) }.is_err();
        if unsafe { IsWindowVisible(hwnd) }.as_bool() && top_level {
            list.push((hwnd.0 as isize, pid, unsafe { IsIconic(hwnd) }.as_bool()));
        }
        BOOL(1)
    }

    let mut windows = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(collect), LPARAM(&mut windows as *mut _ as isize));
    }
    windows
}

/// Whether one of the launcher's programs shows a window that is not minimised.
fn has_open_window(table: Option<&[Process]>, platform: Platform) -> bool {
    // Steam draws its windows in its web helper.
    let names: &[&str] = match platform {
        Platform::Steam => &["steam.exe", "steamwebhelper.exe"],
        _ => launcher_programs(platform),
    };
    let ids: Vec<u32> =
        table.unwrap_or_default().iter().filter(|p| is_launcher_process(p, names, None, false)).map(|p| p.id).collect();
    top_windows().iter().any(|(_, pid, minimised)| ids.contains(pid) && !minimised)
}

/// For `how_long`, minimises each window that one of the launcher's own
/// programs shows (once each, so a window the user opens again stays open).
/// Game windows are never touched: only the launcher's program names count.
fn minimise_launcher_windows(platform: Platform, folder: &Path, how_long: Duration) {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{SW_MINIMIZE, ShowWindow};

    let launcher_ids = || -> Vec<u32> {
        mulch_history::process_table()
            .unwrap_or_default()
            .iter()
            .filter(|p| is_launcher_process(p, launcher_programs(platform), Some(folder), false))
            .map(|p| p.id)
            .collect()
    };
    let started = Instant::now();
    let mut done: Vec<isize> = Vec::new();
    // The process list is the costly part: new every 2 s; windows every 500 ms.
    let mut ids = launcher_ids();
    let mut listed = Instant::now();
    while started.elapsed() < how_long {
        if listed.elapsed() >= MINIMISE_PROCESS_REFRESH {
            ids = launcher_ids();
            listed = Instant::now();
        }
        for (hwnd, pid, minimised) in top_windows() {
            if ids.contains(&pid) && !minimised && !done.contains(&hwnd) {
                done.push(hwnd);
                unsafe {
                    let _ = ShowWindow(HWND(hwnd as *mut _), SW_MINIMIZE);
                }
            }
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

fn mulch_launcher_trace(what: &str) {
    crate::trace::mark(&format!("updates: {what}"));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn process(id: u32, name: &str, path: Option<&str>) -> Process {
        Process { id, name: name.into(), path: path.map(String::from) }
    }

    #[test]
    fn finds_game_processes_by_folder_or_by_name() {
        let dirs = [PathBuf::from(r"D:\Epic Games\rocketleague")];
        let names = ["RocketLeague.exe".to_string()];
        let other = [process(1, "Other.exe", Some(r"D:\Epic Games\rocketleagueX\Other.exe"))];
        assert!(!game_runs(Some(&other), &dirs, &names));
        let by_folder = [process(1, "x.exe", Some(r"d:\epic games\rocketleague\Binaries\x.exe"))];
        assert!(game_runs(Some(&by_folder), &dirs, &names));
        // Windows hides the path: the name counts.
        let hidden = [process(1, "rocketleague.exe", None)];
        assert!(game_runs(Some(&hidden), &dirs, &names));
        // A known path elsewhere with the same name is another program.
        let elsewhere = [process(1, "RocketLeague.exe", Some(r"C:\Copy\RocketLeague.exe"))];
        assert!(!game_runs(Some(&elsewhere), &dirs, &names));
    }

    #[test]
    fn a_game_missing_from_the_scan_is_not_unpinned_nor_a_new_pin() {
        let backup = BTreeMap::from([("Sugar".to_string(), String::new()), ("Gone".to_string(), String::new())]);
        // "Sugar" is still pinned, though this scan found no game for it.
        let ids = vec!["epic:Sugar".to_string()];
        assert_eq!(unpinned_keys(backup.keys(), &ids, "epic:"), ["Gone"]);

        let mut updater = Updater::default();
        updater.track_epic_pins(&ids);
        assert!(!updater.epic_restart_due, "the first pass is no new pin");
        // The game disappears from the scan and comes back: the ids stay the same.
        updater.track_epic_pins(&ids);
        updater.track_epic_pins(&ids);
        assert!(!updater.epic_restart_due);
        // A real new pin.
        updater.track_epic_pins(&["epic:Sugar".to_string(), "epic:Fortnite".to_string()]);
        assert!(updater.epic_restart_due);
    }

    #[test]
    fn a_failed_steam_write_blocks_restarts_for_6_hours() {
        let now = Instant::now();
        let mut writes = SteamWrites::default();
        writes.wrote("730", false, now);
        assert!(writes.blocked("730", now));
        assert!(writes.blocked("730", now + Duration::from_secs(6 * 3600 - 60)));
        assert!(!writes.blocked("730", now + Duration::from_secs(6 * 3600 + 60)));
        // Written, then undid by Steam: blocked too.
        writes.wrote("440", true, now);
        assert!(!writes.blocked("440", now));
        writes.seen("440", false, now);
        assert!(writes.blocked("440", now));
        // Written and kept: not blocked.
        writes.wrote("570", true, now);
        writes.seen("570", true, now);
        assert!(!writes.blocked("570", now));
    }

    #[test]
    fn launchers_start_only_when_the_user_is_free() {
        use windows::Win32::UI::Shell::{QUNS_ACCEPTS_NOTIFICATIONS, QUNS_BUSY, QUNS_RUNNING_D3D_FULL_SCREEN};
        assert!(accepts_notifications(Ok(QUNS_ACCEPTS_NOTIFICATIONS)));
        assert!(!accepts_notifications(Ok(QUNS_BUSY)));
        assert!(!accepts_notifications(Ok(QUNS_RUNNING_D3D_FULL_SCREEN)));
        assert!(!accepts_notifications(Err(windows::core::Error::empty())));

        // With the gate closed, nothing starts (the launcher's program doesn't exist).
        let mut updater = Updater { quiet: Quiet(|| false), ..Updater::default() };
        let launcher = Launcher::from_exe(Platform::Gog, "GOG Galaxy", PathBuf::from(r"C:\nowhere\GalaxyClient.exe"));
        let epic = mulch_epic::updates::Snapshot::load();
        let may_start = updater.may_start(&[], Some(&[]), &epic);
        assert!(!may_start);
        let status = updater.keep_running(Platform::Gog, std::slice::from_ref(&launcher), Some(&[]), may_start);
        assert_eq!(status, Status::StartingLauncher("GOG Galaxy"));
        assert!(updater.launches.is_empty());
        // With the gate open, it tries (and fails: no such program).
        updater.quiet = Quiet(|| true);
        assert!(updater.may_start(&[], Some(&[]), &epic));
        assert_eq!(updater.keep_running(Platform::Gog, &[launcher], Some(&[]), true), Status::NoLauncher);
    }

    #[test]
    fn a_ubisoft_backup_goes_only_when_the_value_is_known() {
        assert_eq!(ubisoft_restore(Some(true)), UbisoftRestore::Write);
        assert_eq!(ubisoft_restore(Some(false)), UbisoftRestore::Drop);
        assert_eq!(ubisoft_restore(None), UbisoftRestore::Keep);
    }

    #[test]
    fn an_unknown_launcher_counts_as_running() {
        // The process list failed.
        assert!(launcher_running(None, Platform::Ubisoft, None, true));
        // A common name whose path can't be read.
        let unknown = [process(1, "Launcher.exe", None)];
        assert!(launcher_running(Some(&unknown), Platform::Rockstar, None, true));
        // Seen for sure: closed.
        let other = [process(1, "notepad.exe", Some(r"C:\Windows\notepad.exe"))];
        assert!(!launcher_running(Some(&other), Platform::Ubisoft, None, true));
        assert!(!launcher_running(Some(&[]), Platform::Steam, None, true));
    }

    #[test]
    fn finds_launchers_by_their_program_names() {
        let folder = Path::new(r"C:\Program Files\Rockstar Games\Launcher");
        // By name, from any folder, even with no path.
        let upc = [process(1, "upc.exe", None)];
        assert!(launcher_running(Some(&upc), Platform::Ubisoft, None, false));
        let steam = [process(1, "Steam.exe", Some(r"D:\Steam\steam.exe"))];
        assert!(launcher_running(Some(&steam), Platform::Steam, None, false));
        // The Blizzard Agent blocks writes, but is not the launcher.
        let agent = [process(1, "Agent.exe", Some(r"C:\ProgramData\Battle.net\Agent\Agent.9886\Agent.exe"))];
        assert!(launcher_running(Some(&agent), Platform::BattleNet, None, true));
        assert!(!launcher_running(Some(&agent), Platform::BattleNet, None, false));
        // The EA service alone is not the EA app.
        let service = [process(1, "EABackgroundService.exe", Some(r"C:\EA\EABackgroundService.exe"))];
        assert!(!launcher_running(Some(&service), Platform::Ea, None, true));
        // A game's own "Launcher.exe" is not Rockstar's.
        let names = launcher_programs(Platform::Rockstar);
        let game = process(1, "Launcher.exe", Some(r"D:\Games\Some Game\Launcher.exe"));
        assert!(!is_launcher_process(&game, names, Some(folder), false));
        let rockstar = process(2, "Launcher.exe", Some(r"C:\Program Files\Rockstar Games\Launcher\Launcher.exe"));
        assert!(is_launcher_process(&rockstar, names, Some(folder), false));
        // A game in a launcher's folder has its own name: its window is never minimised.
        let game = process(3, "RocketLeague.exe", Some(r"C:\Program Files\Epic Games\Launcher\games\RocketLeague.exe"));
        assert!(!is_launcher_process(&game, launcher_programs(Platform::Epic), None, false));
    }

    #[test]
    fn a_launcher_that_keeps_closing_waits_longer() {
        let at = Instant::now();
        let gone = Launch { at, gap: LAUNCHER_START_GAP, last_up: None };
        assert_eq!(gone.next_gap(), LAUNCHER_START_GAP * 2);
        let short = Launch { at, gap: LAUNCHER_START_GAP * 2, last_up: Some(at + Duration::from_secs(60)) };
        assert_eq!(short.next_gap(), LAUNCHER_START_GAP * 4);
        let stayed = Launch { at, gap: LAUNCHER_START_GAP * 4, last_up: Some(at + Duration::from_secs(600)) };
        assert_eq!(stayed.next_gap(), LAUNCHER_START_GAP);
        let long = Launch { at, gap: LAUNCHER_MAX_GAP, last_up: None };
        assert_eq!(long.next_gap(), LAUNCHER_MAX_GAP);
    }

    #[test]
    fn an_unreadable_backup_is_an_error_and_stays() {
        let dir = std::env::temp_dir().join(format!("mulch-backup-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("steam-auto-update.json");
        let read = |path: &Path| read_backup(path, parse_json::<BTreeMap<String, String>>);
        // Not there: an empty backup.
        assert_eq!(read(&path), Ok(BTreeMap::new()));
        // There, but broken: an error, and the file is not changed.
        std::fs::write(&path, "{ broken").unwrap();
        assert!(read(&path).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{ broken");
        // Written through a temporary file; removed when empty.
        let value = BTreeMap::from([("730".to_string(), "0".to_string())]);
        write_backup(&path, &value, false).unwrap();
        assert_eq!(read(&path), Ok(value));
        write_backup(&path, &BTreeMap::<String, String>::new(), true).unwrap();
        assert!(!path.exists());
        write_backup(&path, &BTreeMap::<String, String>::new(), true).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_failed_restore_keeps_the_entry() {
        let mut backup = BTreeMap::from([("a".to_string(), 1), ("b".to_string(), 2), ("c".to_string(), 3)]);
        restore_each(&mut backup, vec!["a".into(), "b".into()], |key, _| key == "a");
        assert_eq!(backup, BTreeMap::from([("b".to_string(), 2), ("c".to_string(), 3)]));
    }

    #[test]
    fn busy_states_show_on_the_tile() {
        assert!(Status::Updating(Some(5)).is_busy());
        assert!(Status::UpdateAvailable("Steam").is_busy());
        assert!(Status::UpdateAtLastStart("Rockstar Games").is_busy());
        assert!(Status::WaitingForGame.is_busy());
        assert!(!Status::UpToDate.is_busy());
        assert!(!Status::KeptByLauncher("Epic Games").is_busy());
        assert!(!Status::UpdatedAt("Epic Games", 0).is_busy());
        assert!(!Status::TurnOnAutoUpdate("EA app").is_busy());
        assert_eq!(Status::Updating(Some(63)).short(), "Updating 63%");
        assert_eq!(Status::UpdateAvailable("Battle.net").short(), "Update waiting");
        assert_eq!(Status::UpdateAvailable("Battle.net").label(), "Update waiting in Battle.net");
        assert_eq!(
            Status::UpdateAtLastStart("Rockstar Games").label(),
            "Update waiting in Rockstar Games, at the last Rockstar Games start"
        );
    }

    #[test]
    fn says_how_long_ago() {
        let now = 1_000_000_000;
        assert_eq!(ago(now - 60, now), "less than an hour ago");
        assert_eq!(ago(now - 3_700, now), "1 hour ago");
        assert_eq!(ago(now - 5 * 3_600, now), "5 hours ago");
        assert_eq!(ago(now - 86_400, now), "1 day ago");
        assert_eq!(ago(now - 20 * 86_400 - 5, now), "20 days ago");
        assert_eq!(ago(now + 10, now), "less than an hour ago");
    }

    #[test]
    fn reads_both_epic_backup_formats() {
        let old = parse_epic_backup(r#"["Sugar"]"#).unwrap();
        assert_eq!(old.games, BTreeMap::from([("Sugar".to_string(), String::new())]));
        assert!(old.settings.is_empty());

        let new = parse_epic_backup(
            r#"{"games":{"Sugar":"acc_Settings"},"settings":{"acc_Settings":{"Allow_RetryCanceledUpdates":"False","Allow_AutoUpdate":null}}}"#,
        )
        .unwrap();
        assert_eq!(new.games["Sugar"], "acc_Settings");
        let settings = &new.settings["acc_Settings"];
        assert_eq!(settings["Allow_RetryCanceledUpdates"].as_deref(), Some("False"));
        assert_eq!(settings["Allow_AutoUpdate"], None);
        assert!(!new.is_empty());
        assert!(parse_epic_backup("{ broken").is_none());
    }

    #[test]
    fn remote_answers_come_from_a_thread_and_stay() {
        let remote: Remote<String> = Remote::default();
        assert_eq!(remote.get("a", || Some("1".into())), None);
        let started = Instant::now();
        while remote.get("a", || Some("2".into())).is_none() && started.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(10));
        }
        // The first answer, until REMOTE_GAP passes.
        assert_eq!(remote.get("a", || Some("3".into())).as_deref(), Some("1"));
        assert_eq!(remote.get("b", || None), None);
    }

    #[test]
    fn a_panicking_request_frees_its_entry() {
        let remote: Remote<String> = Remote::default();
        remote.get("p", || panic!("request failed"));
        let busy = || remote.0.lock().unwrap_or_else(|e| e.into_inner())["p"].busy;
        let started = Instant::now();
        while busy() && started.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(!busy());
    }
}
