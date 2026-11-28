//! Store updates of Xbox and Microsoft Store games, through the Store's own
//! install queue (`AppInstallManager`).
//!
//! - Reading the queue works from a normal process (tested). The queue
//!   holds only work in progress: it can't say that an update exists but
//!   has not started.
//! - Starting an update ([`start_update`]) works from a desktop app, packaged
//!   or not (tested 2026-11-26 and 2026-11-28). Microsoft says the class is
//!   for its own apps, so the call can fail with "access denied": then
//!   MulchLauncher stops asking.

use crate::install_control::{AppInstallItem, AppInstallManager, AppInstallState};
use std::time::{Duration, Instant};
use windows::core::{HRESULT, HSTRING};
use windows_future::AsyncStatus;

/// What the Store does with a game now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StoreState {
    /// Downloading or installing, with how far it is when known.
    Updating(Option<u8>),
    /// In the queue but paused or not started.
    Waiting,
}

/// Why [`start_update`] failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StartError {
    /// The Store refused the caller: don't try again.
    Denied,
    /// No answer within 30 seconds.
    TimedOut,
    Failed(HRESULT),
}

const E_ACCESSDENIED: HRESULT = HRESULT(0x8007_0005_u32 as i32);

/// The game's item in the Store's queue, as a state. `None` when the queue
/// has no item for it (or can't be read).
pub fn state(family_name: &str) -> Option<StoreState> {
    crate::init_winrt();
    let item = item(&AppInstallManager::new().ok()?, family_name)?;
    let status = item.GetCurrentStatus().ok()?;
    classify(
        status.InstallState().ok()?,
        status.PercentComplete().unwrap_or(0.0),
        status.DownloadSizeInBytes().unwrap_or(0),
    )
}

/// How long the Store gets to answer a request to update.
const ANSWER_WAIT: Duration = Duration::from_secs(30);

/// Asks the Store to update the game now. Restarts the game's item only
/// when it is ready to download: an item that the user, a metered network
/// or a low battery paused stays paused. Returns whether the Store has an
/// item for the game afterwards (none: no update). Waits up to 30 seconds
/// for the Store's answer: call it off the UI thread.
///
/// The Store accepted this call from an unpackaged desktop app (tested on
/// 2026-11-26): it updated Microsoft Solitaire Collection 4.27 → 4.28.
pub fn start_update(family_name: &str) -> Result<bool, StartError> {
    crate::init_winrt();
    let manager = AppInstallManager::new().map_err(|e| error(e.code()))?;
    let item = match item(&manager, family_name) {
        Some(item) => item,
        None => {
            let op =
                manager.UpdateAppByPackageFamilyNameAsync(&HSTRING::from(family_name)).map_err(|e| error(e.code()))?;
            let started = Instant::now();
            loop {
                match op.Status().map_err(|e| error(e.code()))? {
                    AsyncStatus::Started if started.elapsed() < ANSWER_WAIT => {
                        std::thread::sleep(Duration::from_millis(250))
                    }
                    AsyncStatus::Started => {
                        let _ = op.Cancel();
                        return Err(StartError::TimedOut);
                    }
                    AsyncStatus::Completed => break,
                    AsyncStatus::Error => {
                        let code = op.ErrorCode().unwrap_or(HRESULT(0));
                        return if code == E_ACCESSDENIED { Err(StartError::Denied) } else { Ok(false) };
                    }
                    _ => return Ok(false),
                }
            }
            match op.GetResults() {
                Ok(item) => item,
                Err(e) if e.code() == E_ACCESSDENIED => return Err(StartError::Denied),
                // No item: no update.
                Err(_) => return Ok(false),
            }
        }
    };
    let state = item.GetCurrentStatus().and_then(|s| s.InstallState()).map_err(|e| error(e.code()))?;
    if state == AppInstallState::ReadyToDownload {
        item.Restart().map_err(|e| error(e.code()))?;
    }
    Ok(true)
}

fn error(code: HRESULT) -> StartError {
    if code == E_ACCESSDENIED { StartError::Denied } else { StartError::Failed(code) }
}

fn item(manager: &AppInstallManager, family_name: &str) -> Option<AppInstallItem> {
    manager
        .AppInstallItems()
        .ok()?
        .into_iter()
        .find(|item| item.PackageFamilyName().is_ok_and(|name| name.to_string().eq_ignore_ascii_case(family_name)))
}

/// The state for an item. `size` is its download size: paused items show 1
/// there, and their percent means nothing.
fn classify(state: AppInstallState, percent: f64, size: u64) -> Option<StoreState> {
    let percent = (size > 1 && percent > 0.0).then(|| percent.clamp(0.0, 100.0) as u8);
    match state {
        AppInstallState::Pending
        | AppInstallState::Starting
        | AppInstallState::AcquiringLicense
        | AppInstallState::Downloading
        | AppInstallState::RestoringData
        | AppInstallState::Installing => Some(StoreState::Updating(percent)),
        AppInstallState::Paused
        | AppInstallState::PausedLowBattery
        | AppInstallState::PausedWiFiRecommended
        | AppInstallState::PausedWiFiRequired
        | AppInstallState::ReadyToDownload => Some(StoreState::Waiting),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_queue_states() {
        assert_eq!(classify(AppInstallState::Downloading, 42.7, 1_000_000), Some(StoreState::Updating(Some(42))));
        assert_eq!(classify(AppInstallState::Installing, 0.0, 1_000_000), Some(StoreState::Updating(None)));
        // As seen on this PC: a paused item with size 1 and 0 percent.
        assert_eq!(classify(AppInstallState::Paused, 0.0, 1), Some(StoreState::Waiting));
        assert_eq!(classify(AppInstallState::Downloading, 50.0, 1), Some(StoreState::Updating(None)));
        assert_eq!(classify(AppInstallState::Completed, 100.0, 1_000_000), None);
        assert_eq!(classify(AppInstallState::Error, 0.0, 0), None);
    }

    /// Reads the real queue: safe (no change), but needs the Store service.
    #[test]
    fn reads_the_queue_without_changing_it() {
        assert_eq!(state("Nobody.NoSuchPackage_0000000000000"), None);
    }
}
