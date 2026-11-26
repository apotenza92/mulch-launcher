//! Small file helpers for the launcher crates that read logs and change
//! launcher settings.

use std::fs;
use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};

/// Writes `contents` to a temporary file next to `path`, flushes it to the
/// disk, and then moves it over `path`. If a step fails, `path` keeps its
/// earlier contents and the temporary file is removed.
pub fn replace_file(path: &Path, contents: &str) -> io::Result<()> {
    let mut temp = path.as_os_str().to_owned();
    temp.push(".mulch-tmp");
    let temp = PathBuf::from(temp);
    let written = (|| {
        let mut file = fs::File::create(&temp)?;
        file.write_all(contents.as_bytes())?;
        file.sync_all()
    })();
    let result = written.and_then(|()| fs::rename(&temp, path));
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

/// Calls `found` with each line of a text file that `keep` accepts, one
/// line at a time, so a large log is never all in memory. Bytes that are
/// not UTF-8 become U+FFFD. Returns `false` when the file can't be opened.
pub fn scan_lines(path: &Path, keep: impl Fn(&str) -> bool, mut found: impl FnMut(&str)) -> bool {
    let Ok(file) = fs::File::open(path) else { return false };
    let mut reader = BufReader::new(file);
    let mut bytes = Vec::new();
    loop {
        bytes.clear();
        match reader.read_until(b'\n', &mut bytes) {
            Ok(0) | Err(_) => break,
            Ok(_) => {
                let line = String::from_utf8_lossy(&bytes);
                let line = line.trim_end_matches(['\r', '\n']);
                if keep(line) {
                    found(line);
                }
            }
        }
    }
    true
}

/// The newest change time of the files in `dir` and below.
pub fn newest_change(dir: &Path) -> Option<std::time::SystemTime> {
    let entries = fs::read_dir(dir).ok()?;
    entries
        .filter_map(Result::ok)
        .filter_map(|entry| match entry.file_type() {
            Ok(kind) if kind.is_dir() => newest_change(&entry.path()),
            Ok(_) => entry.metadata().ok()?.modified().ok(),
            Err(_) => None,
        })
        .max()
}

/// Seconds since 1970 (UTC) for a date and time in UTC.
pub fn unix_time(year: i64, month: u32, day: u32, hour: u32, minute: u32, second: u32) -> Option<u64> {
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    // Days from 1970-01-01 (Howard Hinnant's days_from_civil).
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m = month as i64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + day as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let seconds = days * 86_400 + (hour * 3600 + minute * 60 + second) as i64;
    u64::try_from(seconds).ok()
}

/// Seconds since 1970 now.
pub fn unix_now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Total size of the files in `dir` and below.
pub fn dir_size(dir: &Path) -> u64 {
    let Ok(entries) = fs::read_dir(dir) else { return 0 };
    entries
        .filter_map(Result::ok)
        .map(|entry| match entry.file_type() {
            Ok(kind) if kind.is_dir() => dir_size(&entry.path()),
            Ok(_) => entry.metadata().map(|m| m.len()).unwrap_or(0),
            Err(_) => 0,
        })
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_dates_to_unix_time() {
        assert_eq!(unix_time(1970, 1, 1, 0, 0, 0), Some(0));
        assert_eq!(unix_time(2026, 11, 6, 0, 14, 4), Some(1_793_924_044));
        assert_eq!(unix_time(2000, 2, 29, 12, 0, 0), Some(951_825_600));
        assert_eq!(unix_time(2026, 13, 1, 0, 0, 0), None);
    }

    #[test]
    fn replaces_a_file_and_scans_its_lines() {
        let dir = std::env::temp_dir().join(format!("mulch-files-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.txt");
        replace_file(&path, "one\ntwo\nthree\n").unwrap();
        replace_file(&path, "first\r\nsecond\nthird\n").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "first\r\nsecond\nthird\n");
        assert!(!dir.join("a.txt.mulch-tmp").exists());
        assert_eq!(dir_size(&dir), 20);
        assert!(newest_change(&dir).is_some());

        let mut lines = Vec::new();
        assert!(scan_lines(&path, |l| l.starts_with('f') || l.starts_with('t'), |l| lines.push(l.to_string())));
        assert_eq!(lines, ["first", "third"]);
        assert!(!scan_lines(&dir.join("none"), |_| true, |_| {}));

        // A failed write leaves the file and no temporary file.
        assert!(replace_file(&dir.join("no-such-folder").join("b.txt"), "x").is_err());
        assert!(!dir.join("no-such-folder").exists());
        fs::remove_dir_all(&dir).unwrap();
    }
}
