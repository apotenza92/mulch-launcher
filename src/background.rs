//! Running in the background: the tray icon, one copy of the app at a time,
//! and starting with Windows (off until the user turns it on).

use std::sync::OnceLock;
use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem};
use tray_icon::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError, HANDLE, WAIT_OBJECT_0};
use windows::Win32::System::Threading::{
    CreateEventW, CreateMutexW, EVENT_MODIFY_STATE, OpenEventW, SetEvent, WaitForSingleObject,
};
use windows::Win32::UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow};
use windows::core::HSTRING;

/// What the user picked from the tray icon.
pub enum TrayCommand {
    Show,
    ToggleStartWithWindows,
    Quit,
}

pub struct Tray {
    icon: TrayIcon,
    open: MenuId,
    start_with_windows: CheckMenuItem,
    quit: MenuId,
}

impl Tray {
    /// Must be made on the UI thread, which handles its window messages.
    pub fn new() -> Option<Self> {
        let open = MenuItem::new("Open MulchLauncher", true, None);
        let start_with_windows = CheckMenuItem::new("Start with Windows", true, start_with_windows(), None);
        let quit = MenuItem::new("Quit", true, None);
        let menu = Menu::new();
        menu.append_items(&[&open, &PredefinedMenuItem::separator(), &start_with_windows, &quit]).ok()?;
        // The program's own icon (resource 1, see build.rs).
        let image = tray_icon::Icon::from_resource(1, None).ok()?;
        let icon = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_menu_on_left_click(false)
            .with_icon(image)
            .with_tooltip("MulchLauncher")
            .build()
            .ok()?;
        Some(Self { icon, open: open.id().clone(), start_with_windows, quit: quit.id().clone() })
    }

    /// What the user picked since the last call.
    pub fn poll(&self) -> Vec<TrayCommand> {
        let mut commands = Vec::new();
        while let Ok(event) = TrayIconEvent::receiver().try_recv() {
            if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = event {
                commands.push(TrayCommand::Show);
            }
        }
        while let Ok(event) = MenuEvent::receiver().try_recv() {
            if event.id == self.open {
                commands.push(TrayCommand::Show);
            } else if event.id == *self.start_with_windows.id() {
                commands.push(TrayCommand::ToggleStartWithWindows);
            } else if event.id == self.quit {
                commands.push(TrayCommand::Quit);
            }
        }
        commands
    }

    pub fn set_start_with_windows(&self, on: bool) {
        self.start_with_windows.set_checked(on);
    }

    pub fn set_tooltip(&self, text: &str) {
        let _ = self.icon.set_tooltip(Some(text));
    }
}

/// Names for this copy's lock and "show yourself" signal. Development builds
/// get their own, so they run beside the installed app.
fn instance_name(what: &str) -> HSTRING {
    let kind = if mulch_core::paths::is_packaged() { "" } else { ".Dev" };
    HSTRING::from(format!("Local\\MulchLauncher{kind}.{what}"))
}

/// Set when this is the only copy running: signalled when another copy is
/// started, so this one shows its window instead.
static SHOW_SIGNAL: OnceLock<isize> = OnceLock::new();

/// Makes this the only running copy. Returns false if another copy runs: it
/// has been asked to show its window, and this copy must exit.
/// Keeps the PC from sleeping while MulchLauncher runs (`on`), or lets it
/// sleep again. The display can still turn off. Call it from the main
/// thread: Windows keeps the request while the calling thread lives.
pub fn set_keep_awake(on: bool) {
    use windows::Win32::System::Power::{ES_CONTINUOUS, ES_SYSTEM_REQUIRED, SetThreadExecutionState};
    let flags = if on { ES_CONTINUOUS | ES_SYSTEM_REQUIRED } else { ES_CONTINUOUS };
    // SAFETY: the call only sets this thread's power request.
    unsafe {
        SetThreadExecutionState(flags);
    }
}

pub fn claim_single_instance() -> bool {
    unsafe {
        // Kept open (never closed) for as long as the app runs.
        let Ok(_lock) = CreateMutexW(None, true, &instance_name("Instance")) else { return true };
        if GetLastError() == ERROR_ALREADY_EXISTS {
            if let Ok(signal) = OpenEventW(EVENT_MODIFY_STATE, false, &instance_name("Show")) {
                // Let the other copy bring its window to the front.
                let _ = AllowSetForegroundWindow(ASFW_ANY);
                let _ = SetEvent(signal);
            }
            return false;
        }
        if let Ok(signal) = CreateEventW(None, false, false, &instance_name("Show")) {
            let _ = SHOW_SIGNAL.set(signal.0 as isize);
        }
        true
    }
}

/// Whether another copy asked this one to show its window since the last call.
pub fn show_requested() -> bool {
    SHOW_SIGNAL
        .get()
        .is_some_and(|signal| unsafe { WaitForSingleObject(HANDLE(*signal as *mut _), 0) } == WAIT_OBJECT_0)
}

/// The Store package's startup task (see packaging/store/AppxManifest.xml).
const STARTUP_TASK: &str = "MulchLauncherStartup";
/// Development builds use the registry's Run list instead.
const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_VALUE: &str = "MulchLauncher (development build)";
/// Passed when Windows starts a development build.
pub const BACKGROUND_FLAG: &str = "--background";

/// Whether Windows started this copy (so it starts in the tray, without its window).
pub fn started_by_windows() -> bool {
    if std::env::args().any(|a| a == BACKGROUND_FLAG) {
        return true;
    }
    if !mulch_core::paths::is_packaged() {
        return false;
    }
    use windows::ApplicationModel::Activation::ActivationKind;
    use windows::ApplicationModel::AppInstance;
    AppInstance::GetActivatedEventArgs()
        .and_then(|args| args.Kind())
        .is_ok_and(|kind| kind == ActivationKind::StartupTask)
}

pub fn start_with_windows() -> bool {
    if mulch_core::paths::is_packaged() {
        use windows::ApplicationModel::{StartupTask, StartupTaskState};
        return StartupTask::GetAsync(&HSTRING::from(STARTUP_TASK))
            .and_then(|task| task.get())
            .and_then(|task| task.State())
            .is_ok_and(|state| state == StartupTaskState::Enabled || state == StartupTaskState::EnabledByPolicy);
    }
    let run = winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER).open_subkey(RUN_KEY);
    run.and_then(|key| key.get_value::<String, _>(RUN_VALUE)).is_ok()
}

/// Turns starting with Windows on or off. Returns whether it's on now, or why
/// it couldn't change (the user turned it off in Task Manager, say).
pub fn set_start_with_windows(on: bool) -> Result<bool, String> {
    if mulch_core::paths::is_packaged() {
        use windows::ApplicationModel::{StartupTask, StartupTaskState};
        let task =
            StartupTask::GetAsync(&HSTRING::from(STARTUP_TASK)).and_then(|task| task.get()).map_err(|e| e.message())?;
        if !on {
            task.Disable().map_err(|e| e.message())?;
            return Ok(false);
        }
        let state = task.RequestEnableAsync().and_then(|s| s.get()).map_err(|e| e.message())?;
        return match state {
            StartupTaskState::Enabled | StartupTaskState::EnabledByPolicy => Ok(true),
            StartupTaskState::DisabledByUser => {
                Err("Turn on MulchLauncher in Task Manager > Startup apps first.".to_string())
            }
            StartupTaskState::DisabledByPolicy => Err("Your organisation's policy doesn't allow it.".to_string()),
            _ => Ok(false),
        };
    }
    let (run, _) =
        winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER).create_subkey(RUN_KEY).map_err(|e| e.to_string())?;
    if on {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        run.set_value(RUN_VALUE, &format!("\"{}\" {BACKGROUND_FLAG}", exe.display())).map_err(|e| e.to_string())?;
    } else {
        let _ = run.delete_value(RUN_VALUE);
    }
    Ok(on)
}
