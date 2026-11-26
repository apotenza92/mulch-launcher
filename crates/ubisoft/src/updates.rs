//! Ubisoft Connect's switch for automatic game patches: in
//! `%LOCALAPPDATA%\Ubisoft Game Launcher\settings.yaml`,
//!
//! ```yaml
//! autoPatching:
//!   enabled: true
//! ```
//!
//! Ubisoft Connect writes the whole file when it saves its settings, so
//! change it only while Ubisoft Connect is closed. The change is one line;
//! the YAML is never written out again in full. No file shows the update
//! state of a game.

use mulch_core::files;
use std::fs;
use std::io;
use std::path::PathBuf;

pub fn settings_path() -> Option<PathBuf> {
    let path = PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join(r"Ubisoft Game Launcher\settings.yaml");
    path.is_file().then_some(path)
}

/// `autoPatching.enabled`, if the file has it.
pub fn auto_patching() -> Option<bool> {
    find(&fs::read_to_string(settings_path()?).ok()?).map(|(_, on)| on)
}

/// Sets `autoPatching.enabled`. Changes nothing when the file doesn't have
/// the key. Returns whether the file changed.
pub fn set_auto_patching(on: bool) -> io::Result<bool> {
    let path = settings_path().ok_or_else(|| io::Error::other("no Ubisoft Connect settings"))?;
    let text = fs::read_to_string(&path)?;
    match with_auto_patching(&text, on) {
        Some(changed) if changed != text => {
            files::replace_file(&path, &changed)?;
            Ok(true)
        }
        _ => Ok(false),
    }
}

/// The byte range of the `enabled` value under `autoPatching:`, and its value.
fn find(text: &str) -> Option<(std::ops::Range<usize>, bool)> {
    let mut at = 0;
    let mut inside = false;
    for line in text.split_inclusive('\n') {
        let start = at;
        at += line.len();
        let body = line.trim_end_matches(['\r', '\n']);
        if body.trim().is_empty() || body.trim_start().starts_with('#') {
            continue;
        }
        let indented = body.starts_with([' ', '\t']);
        if !indented {
            inside = body.trim_end() == "autoPatching:";
            continue;
        }
        let Some(value) = body.trim_start().strip_prefix("enabled:").filter(|_| inside) else { continue };
        let value = value.trim();
        let on = match value {
            "true" => true,
            "false" => false,
            _ => return None,
        };
        let offset = body.rfind(value)?;
        return Some((start + offset..start + offset + value.len(), on));
    }
    None
}

/// `text` with `autoPatching.enabled` set to `on`, every other byte kept.
fn with_auto_patching(text: &str, on: bool) -> Option<String> {
    let (range, _) = find(text)?;
    Some(format!("{}{}{}", &text[..range.start], if on { "true" } else { "false" }, &text[range.end..]))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The start of this PC's file (CRLF line ends), with the value off.
    const SETTINGS: &str = "autoPatching:\r\n  enabled: false\r\nbranded_installer:\r\n  pending_protocol: \"\"\r\ndownloads:\r\n  limit: 200000000\r\n  limitEnabled: false\r\n  pauseOnGameLaunch: true\r\nuser:\r\n  closebehavior: CloseBehavior_Minimize\r\n  start_on_windows_start: false\r\n";

    #[test]
    fn reads_and_changes_one_line() {
        assert_eq!(find(SETTINGS).map(|(_, on)| on), Some(false));
        let on = with_auto_patching(SETTINGS, true).unwrap();
        assert_eq!(on, SETTINGS.replace("  enabled: false", "  enabled: true"));
        assert_eq!(with_auto_patching(&on, false).as_deref(), Some(SETTINGS));
    }

    #[test]
    fn ignores_enabled_keys_of_other_sections() {
        let text = "downloads:\n  enabled: false\nautoPatching:\n  other: 1\n  enabled: true\n";
        let (range, on) = find(text).unwrap();
        assert!(on);
        assert_eq!(&text[range.start - 11..range.end], "  enabled: true");
        assert_eq!(find("downloads:\n  enabled: false\n"), None);
        assert_eq!(find("autoPatching:\n  enabled: maybe\n"), None);
    }
}
