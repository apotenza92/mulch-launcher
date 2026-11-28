//! Whether a newer build of a GOG game is out.
//!
//! The installed build is `buildId` in `<install dir>\goggame-<id>.info`
//! (JSON). GOG's public content system lists each product's builds, newest
//! first: `https://content-system.gog.com/products/<id>/os/windows/builds?generation=2`.
//! Games on a private or beta branch, and old installers with no `buildId`
//! or with a build that the list doesn't have, give no answer.
//!
//! Galaxy's log (`ProgramData\GOG.com\Galaxy\logs\GalaxyClient.log`) shows
//! when it installs or updates a game. It logs the job first, when the
//! update starts (`Job 'ProductUpdate (<id>) id: 6 state: Running' state
//! changed`), then the game's state (`Storing new ProductState for product
//! <id> => operation state: updating, ...`). At the end it logs the state
//! `nothing` and the job `Completed`. Seen on 2026-11-28, Galaxy 2.0, with
//! a roll back and an update of Knytt Classic.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

/// How long a request to GOG can take.
const TIMEOUT: Duration = Duration::from_secs(10);

/// The installed build of game `id` in `install_dir`.
pub fn installed_build(install_dir: &Path, id: &str) -> Option<String> {
    let text = std::fs::read_to_string(install_dir.join(format!("goggame-{id}.info"))).ok()?;
    parse_info(&text)
}

/// The public builds of game `id` on the main branch, newest first, from
/// the network. Blocks for up to 10 seconds: call it off the UI thread.
pub fn main_builds(id: &str) -> Option<Vec<String>> {
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let url = format!("https://content-system.gog.com/products/{id}/os/windows/builds?generation=2");
    let agent = ureq::AgentBuilder::new().timeout(TIMEOUT).build();
    let json: serde_json::Value = agent.get(&url).call().ok()?.into_json().ok()?;
    parse_builds(&json)
}

/// Whether the installed build is older than the newest one in `builds`.
/// `None` (unknown) when the installed build is not in the list at all, for
/// example a beta build or a build from an offline installer.
pub fn needs_update(installed: &str, builds: &[String]) -> Option<bool> {
    let newest = builds.first()?;
    builds.iter().any(|b| b == installed).then(|| newest != installed)
}

/// Whether Galaxy installs or updates game `id` now, as its log last said.
/// `None` when the log has nothing about the game.
pub fn updating(id: &str) -> Option<bool> {
    let log = PathBuf::from(std::env::var_os("ProgramData")?).join(r"GOG.com\Galaxy\logs\GalaxyClient.log");
    busy_products(&log).remove(id)
}

/// Whether each product in a Galaxy log is busy (installed, updated or
/// repaired), as its last job line or state line says. Reads only the
/// lines added since the last call (the log is large).
fn busy_products(path: &Path) -> HashMap<String, bool> {
    /// By file: where the read stopped, and what it said so far.
    type Cache = HashMap<PathBuf, (u64, HashMap<String, bool>)>;
    static CACHE: Mutex<Option<Cache>> = Mutex::new(None);
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    let (offset, busy) = cache.get_or_insert_with(HashMap::new).entry(path.to_path_buf()).or_default();
    let Ok(mut file) = std::fs::File::open(path) else { return HashMap::new() };
    let len = file.metadata().map(|m| m.len()).unwrap_or(0);
    // A new log (Galaxy starts a new file): read it from the start.
    if len < *offset {
        *offset = 0;
        busy.clear();
    }
    if file.seek(SeekFrom::Start(*offset)).is_err() {
        return busy.clone();
    }
    let mut reader = BufReader::new(file);
    let mut bytes = Vec::new();
    loop {
        bytes.clear();
        match reader.read_until(b'\n', &mut bytes) {
            // Stop before a line that Galaxy is still writing.
            Ok(0) | Err(_) => break,
            Ok(_) if !bytes.ends_with(b"\n") => break,
            Ok(n) => {
                *offset += n as u64;
                let line = String::from_utf8_lossy(&bytes);
                if let Some((id, now)) = parse_job(&line).or_else(|| parse_state(&line)) {
                    busy.insert(id, now);
                }
            }
        }
    }
    busy.clone()
}

/// A `Job 'ProductUpdate (<id>) id: 6 state: Running' state changed` line:
/// the product, and whether the job runs. Galaxy logs it when the user or
/// the auto update starts the job, before the download, and again when it
/// ends (`Completed`). Other jobs (an uninstall, say) don't count.
fn parse_job(line: &str) -> Option<(String, bool)> {
    let rest = &line[line.find("Job 'Product")? + "Job 'Product".len()..];
    let (kind, rest) = rest.split_once(" (")?;
    let (id, rest) = rest.split_once(") id: ")?;
    let state = rest.split_once(" state: ")?.1.split_once("' state changed")?.0;
    if !matches!(kind, "Install" | "Update" | "Repair" | "Verify") || !is_product_id(id) {
        return None;
    }
    Some((id.to_string(), state == "Running"))
}

/// A `Storing new ProductState for product <id> => operation state:
/// updating, ...` line: the product, and whether the operation changes its
/// files.
fn parse_state(line: &str) -> Option<(String, bool)> {
    const START: &str = "Storing new ProductState for product ";
    let rest = &line[line.find(START)? + START.len()..];
    let (id, rest) = rest.split_once(" => operation state: ")?;
    let state: String = rest.chars().take_while(char::is_ascii_alphabetic).collect();
    let id = id.trim();
    if !is_product_id(id) || state.is_empty() {
        return None;
    }
    Some((id.to_string(), matches!(state.as_str(), "installing" | "updating" | "repairing" | "verifying")))
}

fn is_product_id(id: &str) -> bool {
    !id.is_empty() && id.chars().all(|c| c.is_ascii_digit())
}

fn parse_info(text: &str) -> Option<String> {
    let info: serde_json::Value = serde_json::from_str(text.trim_start_matches('\u{feff}')).ok()?;
    as_id(&info["buildId"])
}

/// The builds in the list on the main branch that are public, in list order.
fn parse_builds(json: &serde_json::Value) -> Option<Vec<String>> {
    let builds: Vec<String> = json["items"]
        .as_array()?
        .iter()
        .filter(|item| item["branch"].is_null() && item["public"].as_bool() != Some(false))
        .filter_map(|item| as_id(&item["build_id"]))
        .collect();
    (!builds.is_empty()).then_some(builds)
}

/// A build id, sent as a string or a number.
fn as_id(value: &serde_json::Value) -> Option<String> {
    let id = value.as_str().map(String::from).or_else(|| value.as_u64().map(|n| n.to_string()))?;
    (!id.trim().is_empty()).then(|| id.trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A `goggame-<id>.info` file (fields as Heroic's `GOGGameDotInfoFile`).
    const INFO: &str = r#"{"buildId":"58219213617843251","clientId":"x","gameId":"1207658930","language":"English","name":"The Witcher 3","playTasks":[],"rootGameId":"1207658930","version":1}"#;

    /// The shape of the builds list, as fetched for product 1207658930.
    const BUILDS: &str = r#"{"total_count":3,"count":3,"items":[
        {"build_id":"60000000000000001","product_id":"1207658930","os":"windows","branch":"beta","version_name":"4.05b","tags":[],"public":true,"date_published":"2026-11-20T10:00:00+0000","generation":2},
        {"build_id":"59000000000000000","product_id":"1207658930","os":"windows","branch":null,"version_name":"4.05","tags":[],"public":true,"date_published":"2026-11-10T10:00:00+0000","generation":2},
        {"build_id":"58219213617843251","product_id":"1207658930","os":"windows","branch":null,"version_name":"4.04","tags":[],"public":true,"date_published":"2026-01-10T10:00:00+0000","generation":2}],
        "has_private_branches":false}"#;

    #[test]
    fn compares_the_installed_build_with_the_main_branch() {
        assert_eq!(parse_info(INFO).as_deref(), Some("58219213617843251"));
        let builds = parse_builds(&serde_json::from_str(BUILDS).unwrap()).unwrap();
        assert_eq!(builds, ["59000000000000000", "58219213617843251"]);
        assert_eq!(needs_update("58219213617843251", &builds), Some(true));
        assert_eq!(needs_update("59000000000000000", &builds), Some(false));
        // The beta build, or a build that the list doesn't have: unknown.
        assert_eq!(needs_update("60000000000000001", &builds), None);
        assert_eq!(needs_update("1", &builds), None);
        assert_eq!(parse_info(r#"{"gameId":"1"}"#), None);
        assert_eq!(parse_builds(&serde_json::json!({"items": []})), None);
        assert_eq!(main_builds("1/../2"), None);
    }

    /// Lines from this PC's `GalaxyClient.log` (2026-11-28, an update of Knytt Classic).
    const LOG: &str = "\
2026-11-28 21:00:01.982 [Information][JobQueueImpl (7)] [TID 10252][galaxy_client]: Job 'ProductUpdate (1940274368) id: 6 state: Running' state changed\n\
2026-11-28 21:00:08.462 [Information][SubSyst~ thread (4)] [TID 34588][galaxy_client]: Storing new ProductState for product 1940274368 => operation state: updating, installation state: installed.\n\
2026-11-28 21:00:13.667 [Information][SubSyst~ thread (4)] [TID 34588][galaxy_client]: Changing operation state of product 1940274368 from updating to nothing\n";
    const DONE: &str = "\
2026-11-28 21:00:14.682 [Information][SubSyst~ thread (4)] [TID 34588][galaxy_client]: Storing new ProductState for product 1940274368 => operation state: nothing, installation state: installed.\n\
2026-11-28 21:00:14.695 [Information][JobQueueImpl (7)] [TID 10252][galaxy_client]: Job 'ProductUpdate (1940274368) id: 6 state: Completed' state changed\n";

    #[test]
    fn reads_jobs_and_states_from_the_log() {
        let mut lines = LOG.lines();
        assert_eq!(parse_job(lines.next().unwrap()), Some(("1940274368".into(), true)));
        assert_eq!(parse_state(lines.next().unwrap()), Some(("1940274368".into(), true)));
        assert_eq!(parse_state(lines.next().unwrap()), None);
        let mut done = DONE.lines();
        assert_eq!(parse_state(done.next().unwrap()), Some(("1940274368".into(), false)));
        assert_eq!(parse_job(done.next().unwrap()), Some(("1940274368".into(), false)));
        let uninstall = "Job 'ProductUninstall (1940274368) id: 7 state: Running' state changed";
        assert_eq!(parse_job(uninstall), None);
    }

    #[test]
    fn reads_only_new_and_whole_lines() {
        let dir = std::env::temp_dir().join(format!("mulch-gog-log-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("GalaxyClient.log");
        // The job started: busy before the download.
        let first = &LOG[..LOG.find('\n').unwrap() + 1];
        std::fs::write(&path, first).unwrap();
        assert_eq!(busy_products(&path).get("1940274368"), Some(&true));
        // A line still being written waits.
        std::fs::write(&path, format!("{LOG}{}", &DONE[..60])).unwrap();
        assert_eq!(busy_products(&path).get("1940274368"), Some(&true));
        std::fs::write(&path, format!("{LOG}{DONE}")).unwrap();
        assert_eq!(busy_products(&path).get("1940274368"), Some(&false));
        // A new, shorter log starts again.
        std::fs::write(&path, first).unwrap();
        assert_eq!(busy_products(&path).get("1940274368"), Some(&true));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
