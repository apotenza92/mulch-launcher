//! Single instance, startup and Windows power management.

use std::sync::OnceLock;
use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError, HANDLE, WAIT_OBJECT_0};
use windows::Win32::System::Threading::{
    CreateEventW, CreateMutexW, EVENT_MODIFY_STATE, OpenEventW, SetEvent, WaitForSingleObject,
};
use windows::Win32::UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow};
use windows::core::HSTRING;

/// Names for this copy's lock and "show yourself" signal. Development builds
/// get their own, so they run beside the installed app.
fn instance_name(what: &str) -> HSTRING {
    let kind = if mulch_core::paths::is_packaged() { "" } else { ".Dev" };
    HSTRING::from(format!("Local\\MulchLauncher{kind}.{what}"))
}

/// Set when this is the only copy running: signalled when another copy is
/// started, so this one shows its window instead.
static SHOW_SIGNAL: OnceLock<isize> = OnceLock::new();

/// Windows ties this request to the UI thread. The display can turn off.
pub fn set_keep_awake(on: bool) -> bool {
    use windows::Win32::System::Power::{ES_CONTINUOUS, ES_SYSTEM_REQUIRED, SetThreadExecutionState};
    let flags = if on { ES_CONTINUOUS | ES_SYSTEM_REQUIRED } else { ES_CONTINUOUS };
    unsafe { SetThreadExecutionState(flags).0 != 0 }
}

/// A second launch asks the existing window to come to the front.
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
        run.set_value(RUN_VALUE, &format!("\"{}\"", exe.display())).map_err(|e| e.to_string())?;
    } else {
        let _ = run.delete_value(RUN_VALUE);
    }
    Ok(on)
}
