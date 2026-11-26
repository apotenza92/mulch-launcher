//! Whether a Rockstar game needs an update, from the launcher's log.
//!
//! The launcher's settings and title files are encrypted. Its plain text log,
//! `<Documents>\Rockstar Games\Launcher\launcher.log`, gets a table of the
//! installed titles each time the launcher starts:
//!
//! ```text
//! [titlestorage] Installed titles:
//! [titlestorage]  Title     Progress       Version    Location
//! [titlestorage]  <name>    Needs update   <version>  <folder>
//! ```
//!
//! The launcher rotates the log to `launcher.01.log` and so on at each start.
//! The table shows the state when the launcher started, not live progress.

use std::path::{Path, PathBuf};

/// A title's `Progress` column.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Progress {
    NeedsUpdate,
    UpToDate,
    /// Any other value (for example `AtInstall` or `InGame`).
    Other,
}

/// The `Progress` of the title named `name` or installed in `install_dir`,
/// from the newest table in the launcher's logs.
pub fn progress(name: &str, install_dir: &Path) -> Option<Progress> {
    let dir = documents()?.join(r"Rockstar Games\Launcher");
    let logs =
        std::iter::once(dir.join("launcher.log")).chain((1..=9).map(|n| dir.join(format!("launcher.{n:02}.log"))));
    // The newest log that has a table. Bytes that are not UTF-8 (a title or
    // folder name in another code page) become U+FFFD and don't stop the read.
    let table = logs
        .filter_map(|path| std::fs::read(path).ok())
        .find_map(|bytes| last_table(&String::from_utf8_lossy(&bytes)))?;
    find(&table, name, install_dir)
}

/// The Documents folder, wherever it is (OneDrive can move it).
fn documents() -> Option<PathBuf> {
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::{FOLDERID_Documents, KF_FLAG_DEFAULT, SHGetKnownFolderPath};
    unsafe {
        let path = SHGetKnownFolderPath(&FOLDERID_Documents, KF_FLAG_DEFAULT, None).ok()?;
        let text = path.to_string().ok();
        CoTaskMemFree(Some(path.0 as _));
        text.map(PathBuf::from)
    }
}

/// One row of the table.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Row {
    title: String,
    progress: String,
    location: String,
}

/// The rows of the last `Installed titles:` table in a log (`None` when the
/// log has no table).
fn last_table(text: &str) -> Option<Vec<Row>> {
    let mut table = None;
    let mut lines = text.lines();
    while let Some(line) = lines.next() {
        if !line.contains("[titlestorage] Installed titles:") {
            continue;
        }
        let mut rows = Vec::new();
        // The header row, then one row for each title.
        let _header = lines.next();
        for line in lines.by_ref() {
            let Some((_, rest)) = line.split_once("[titlestorage]") else { break };
            let cells: Vec<&str> = rest.split("  ").map(str::trim).filter(|c| !c.is_empty()).collect();
            let [title, progress, _version, location, ..] = cells.as_slice() else { break };
            rows.push(Row { title: title.to_string(), progress: progress.to_string(), location: location.to_string() });
        }
        table = Some(rows);
    }
    table
}

/// The row for the game: by folder first, then by name.
fn find(rows: &[Row], name: &str, install_dir: &Path) -> Option<Progress> {
    let folder = |p: &str| p.trim().trim_end_matches(['\\', '/']).to_lowercase();
    let wanted = folder(&install_dir.to_string_lossy());
    let row = rows
        .iter()
        .find(|row| folder(&row.location) == wanted)
        .or_else(|| rows.iter().find(|row| row.title.eq_ignore_ascii_case(name.trim())))?;
    Some(match row.progress.to_ascii_lowercase().as_str() {
        "needs update" => Progress::NeedsUpdate,
        "up-to-date" => Progress::UpToDate,
        _ => Progress::Other,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The header is from this PC's `launcher.log` (2026-11-26). It had no
    /// game, so the rows follow the same column layout.
    const LOG: &str = "[2026-11-26 17:09:35.704] [DISPLAY] [Main ] [launcher] Launcher: 0, *0,  4, 1239, -1, 0, 0\n\
[2026-11-26 17:09:35.704] [DISPLAY] [Main ] [titlestorage] Installed titles:\n\
[2026-11-26 17:09:35.704] [DISPLAY] [Main ] [titlestorage]  Title                             Progress               Version              Location                                                    \n\
[2026-11-26 17:09:35.704] [DISPLAY] [Main ] [titlestorage]  Red Dead Redemption 2            Needs update           1.0.1491.50          D:\\Games\\Red Dead Redemption 2                            \n\
[2026-11-26 17:09:35.704] [DISPLAY] [Main ] [titlestorage]  Grand Theft Auto V                Up-to-date             1.0.3095.0           C:\\Program Files\\Rockstar Games\\Grand Theft Auto V\\      \n\
[2026-11-26 17:09:35.705] [DISPLAY] [Main ] [preqmanager] Could not get preq list from disk; no preqs known to be installed.\n";

    #[test]
    fn reads_the_installed_titles_table() {
        let rows = last_table(LOG).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].title, "Red Dead Redemption 2");
        assert_eq!(rows[1].location, r"C:\Program Files\Rockstar Games\Grand Theft Auto V\");

        let rdr2 = find(&rows, "Red Dead Redemption 2", Path::new(r"E:\elsewhere"));
        assert_eq!(rdr2, Some(Progress::NeedsUpdate));
        // By folder, whatever our name for it.
        let gta =
            find(&rows, "Grand Theft Auto V Legacy", Path::new(r"C:\Program Files\Rockstar Games\Grand Theft Auto V"));
        assert_eq!(gta, Some(Progress::UpToDate));
        assert_eq!(find(&rows, "Bully", Path::new(r"C:\x")), None);
    }

    #[test]
    fn uses_the_last_table_and_handles_an_empty_one() {
        // This PC's log: a header and no titles.
        let empty = LOG.lines().take(3).collect::<Vec<_>>().join("\n");
        assert_eq!(last_table(&empty), Some(Vec::new()));
        let twice = format!("{LOG}{}", empty);
        assert_eq!(last_table(&twice), Some(Vec::new()));
        assert_eq!(last_table("nothing here"), None);
    }
}
