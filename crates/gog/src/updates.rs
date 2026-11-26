//! Whether a newer build of a GOG game is out.
//!
//! The installed build is `buildId` in `<install dir>\goggame-<id>.info`
//! (JSON). GOG's public content system lists each product's builds, newest
//! first: `https://content-system.gog.com/products/<id>/os/windows/builds?generation=2`.
//! Games on a private or beta branch, and old installers with no `buildId`
//! or with a build that the list doesn't have, give no answer.

use std::path::Path;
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
}
