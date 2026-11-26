//! Battle.net update state and the per-game auto update setting.
//!
//! - Update available: a game folder has a hidden `.build.info` (a table,
//!   `|` between columns, header `Name!TYPE:size|...`, `##` lines are
//!   comments) with the installed build. Blizzard's public version list,
//!   `https://<region>.version.battle.net/<product>/versions`, has the same
//!   format and holds the newest build for each region. A game folder with
//!   no `.build.info` (Hearthstone) has a `.product.db` with the same facts
//!   (see [`crate::product_db`]).
//! - Auto update: `%APPDATA%\Battle.net\Battle.net.config` (JSON, every value
//!   is a string) has one object per game in `Games`, found by its
//!   `ServerUid`. Its `AutoUpdate` is `"false"` when the user turned auto
//!   update off. Battle.net keeps the file in memory and writes it back, so
//!   change it only while Battle.net is closed.
//!
//! The Blizzard Agent's local HTTP API is not used: it refuses callers that
//! Blizzard did not sign.

use crate::product_db;
use mulch_core::{files, registry};
use std::collections::HashMap;
use std::fs;
use std::io;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// How long a request to the version list can take.
const TIMEOUT: Duration = Duration::from_secs(10);

/// The installed build of a game, from its `.build.info`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BuildInfo {
    /// Region of the build, such as `us` or `eu`.
    pub region: String,
    /// The product code for the version list, such as `pro` or `wow`.
    pub product: String,
    pub build_key: String,
    pub version: String,
}

/// The newest build in a region, from the public version list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Latest {
    pub build_config: String,
    pub version: String,
}

impl BuildInfo {
    /// Whether `latest` is a different build from this one.
    pub fn needs_update(&self, latest: &Latest) -> bool {
        if !self.build_key.is_empty() && !latest.build_config.is_empty() {
            return !self.build_key.eq_ignore_ascii_case(&latest.build_config);
        }
        !self.version.is_empty() && !latest.version.is_empty() && self.version != latest.version
    }
}

/// The Battle.net id (`--uid=`) of the game installed in `install_dir`.
pub fn uid_for(install_dir: &Path) -> Option<String> {
    let wanted = install_dir.to_string_lossy().trim_end_matches('\\').to_lowercase();
    registry::uninstall_entries().iter().find_map(|entry| {
        let dir = registry::clean_path(&entry.install_location);
        (dir.to_string_lossy().trim_end_matches('\\').to_lowercase() == wanted)
            .then(|| super::uid(&entry.uninstall_string).map(String::from))
            .flatten()
    })
}

/// The installed build of the game in `install_dir` (or the folder above it,
/// where World of Warcraft keeps it). `uid` picks the row when the file lists
/// more than one product.
///
/// Games without `.build.info` (Hearthstone, for example) have a
/// `.product.db` there instead: see [`crate::product_db`].
pub fn build_info(install_dir: &Path, uid: &str) -> Option<BuildInfo> {
    let dirs = || [Some(install_dir), install_dir.parent()].into_iter().flatten();
    if let Some(info) = dirs()
        .find_map(|dir| fs::read_to_string(dir.join(".build.info")).ok())
        .and_then(|text| parse_build_info(&text, uid))
    {
        return Some(info);
    }
    let install = dirs().find_map(product_db::game_install)?;
    let agent = product_db::agent_database()
        .and_then(|path| fs::read(path).ok())
        .map(|bytes| product_db::parse_database(&bytes))
        .unwrap_or_default();
    from_install(&install, uid, &agent)
}

/// The installed build from an install record. The product code comes from
/// the Agent's database, else from the record, else from [`KNOWN_PRODUCTS`].
fn from_install(install: &product_db::Install, uid: &str, agent: &[product_db::Install]) -> Option<BuildInfo> {
    let product = agent
        .iter()
        .find(|i| i.uid.eq_ignore_ascii_case(uid) && !i.product.is_empty())
        .map(|i| i.product.clone())
        .or_else(|| Some(install.product.clone()).filter(|p| !p.is_empty()))
        .or_else(|| known_product(uid))?;
    let info = BuildInfo {
        region: Some(install.region.to_ascii_lowercase()).filter(|r| !r.is_empty()).unwrap_or_else(|| "us".into()),
        product,
        build_key: install.build_key.clone(),
        version: install.version.clone(),
    };
    (!info.build_key.is_empty() || !info.version.is_empty()).then_some(info)
}

/// Battle.net uid (start) to product code for the version list, used only
/// when no install record names the code.
const KNOWN_PRODUCTS: &[(&str, &str)] = &[
    ("hs_beta", "hsb"),
    ("wow", "wow"),
    ("prometheus", "pro"),
    ("diablo3", "d3"),
    ("s2", "s2"),
    ("heroes", "hero"),
    ("fen", "fenris"),
    ("osi", "osi"),
    ("w3", "w3"),
];

/// The code for `uid` from [`KNOWN_PRODUCTS`] (longest matching start).
fn known_product(uid: &str) -> Option<String> {
    let uid = uid.to_ascii_lowercase();
    KNOWN_PRODUCTS
        .iter()
        .filter(|(start, _)| uid.starts_with(start))
        .max_by_key(|(start, _)| start.len())
        .map(|(_, code)| code.to_string())
}

/// The newest build of `product` in `region`, from the network. Blocks for
/// up to 10 seconds: call it off the UI thread.
pub fn latest(region: &str, product: &str) -> Option<Latest> {
    let url = versions_url(region, product)?;
    let agent = ureq::AgentBuilder::new().timeout(TIMEOUT).build();
    let text = agent.get(&url).call().ok()?.into_string().ok()?;
    parse_versions(&text, region)
}

fn versions_url(region: &str, product: &str) -> Option<String> {
    let product_ok = !product.is_empty() && product.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    product_ok.then(|| format!("https://{}.version.battle.net/{product}/versions", clean_region(region)))
}

/// A region for the version list host name: two or three letters, else `us`.
fn clean_region(region: &str) -> String {
    let region = region.trim().to_ascii_lowercase();
    if (2..=3).contains(&region.len()) && region.chars().all(|c| c.is_ascii_lowercase()) { region } else { "us".into() }
}

/// Rows of a Blizzard table, by column name (the part before `!`).
fn parse_table(text: &str) -> Vec<HashMap<String, String>> {
    let mut lines = text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with("##"));
    let Some(header) = lines.next() else { return Vec::new() };
    let columns: Vec<String> =
        header.split('|').map(|c| c.split('!').next().unwrap_or_default().trim().to_string()).collect();
    lines.map(|line| columns.iter().cloned().zip(line.split('|').map(|v| v.trim().to_string())).collect()).collect()
}

fn parse_build_info(text: &str, uid: &str) -> Option<BuildInfo> {
    let rows = parse_table(text);
    let active: Vec<&HashMap<String, String>> =
        rows.iter().filter(|row| row.get("Active").is_none_or(|a| a == "1")).collect();
    let uid = uid.to_lowercase();
    let product = |row: &HashMap<String, String>| row.get("Product").cloned().unwrap_or_default();
    // The row whose product code starts the uid (`wow` for `wow_enus`), else the first.
    let row = active
        .iter()
        .filter(|row| {
            let code = product(row).to_lowercase();
            !code.is_empty() && uid.starts_with(&code)
        })
        .max_by_key(|row| product(row).len())
        .or_else(|| active.first())?;
    let value = |key: &str| row.get(key).cloned().unwrap_or_default();
    let info = BuildInfo {
        region: Some(value("Branch")).filter(|b| !b.is_empty()).unwrap_or_else(|| "us".into()),
        product: product(row),
        build_key: value("Build Key"),
        version: value("Version"),
    };
    (!info.product.is_empty()).then_some(info)
}

fn parse_versions(text: &str, region: &str) -> Option<Latest> {
    let region = clean_region(region);
    let rows = parse_table(text);
    let row = rows.iter().find(|row| row.get("Region").is_some_and(|r| r.eq_ignore_ascii_case(&region)))?;
    let value = |key: &str| row.get(key).cloned().unwrap_or_default();
    let latest = Latest { build_config: value("BuildConfig"), version: value("VersionsName") };
    (!latest.build_config.is_empty() || !latest.version.is_empty()).then_some(latest)
}

/// `%APPDATA%\Battle.net\Battle.net.config`.
pub fn config_path() -> Option<PathBuf> {
    let path = PathBuf::from(std::env::var_os("APPDATA")?).join(r"Battle.net\Battle.net.config");
    path.is_file().then_some(path)
}

/// The game's key in `Games` (found by `ServerUid`) and its `AutoUpdate`
/// value, if it has one.
pub fn auto_update(uid: &str) -> Option<(String, Option<String>)> {
    find_auto_update(&fs::read_to_string(config_path()?).ok()?, uid)
}

fn find_auto_update(text: &str, uid: &str) -> Option<(String, Option<String>)> {
    let config: serde_json::Value = serde_json::from_str(text).ok()?;
    let (key, game) = config["Games"]
        .as_object()?
        .iter()
        .find(|(_, game)| game["ServerUid"].as_str().is_some_and(|u| u.eq_ignore_ascii_case(uid)))?;
    Some((key.clone(), game["AutoUpdate"].as_str().map(String::from)))
}

/// Sets `Games.<key>.AutoUpdate` to `to`, only when it is now exactly
/// `from`. Changes only that value in the file. Returns whether it changed.
pub fn set_auto_update(key: &str, from: &str, to: &str) -> io::Result<bool> {
    let path = config_path().ok_or_else(|| io::Error::other("no Battle.net config"))?;
    let text = fs::read_to_string(&path)?;
    let Some(changed) = with_auto_update(&text, key, from, to) else { return Ok(false) };
    files::replace_file(&path, &changed)?;
    Ok(true)
}

/// `text` with `Games.<key>.AutoUpdate` changed from `from` to `to`, and
/// every other byte as it was. `None` when the value isn't `from`, or when
/// the result would differ in anything else.
fn with_auto_update(text: &str, key: &str, from: &str, to: &str) -> Option<String> {
    let span = string_span(text, &["Games", key, "AutoUpdate"])?;
    if &text[span.clone()] != from {
        return None;
    }
    let changed = format!("{}{to}{}", &text[..span.start], &text[span.end..]);
    // Check: the only change is that one value.
    let mut expected: serde_json::Value = serde_json::from_str(text).ok()?;
    expected["Games"][key]["AutoUpdate"] = serde_json::Value::String(to.to_string());
    let actual: serde_json::Value = serde_json::from_str(&changed).ok()?;
    (actual == expected).then_some(changed)
}

/// The byte range inside the quotes of the string at `path` (object keys
/// from the top) in the JSON `text`.
fn string_span(text: &str, path: &[&str]) -> Option<Range<usize>> {
    let mut parser = Parser { text, at: 0 };
    parser.value(Some(path)).ok().flatten()
}

/// Just enough of a JSON reader to find where one value is in the text.
struct Parser<'a> {
    text: &'a str,
    at: usize,
}

impl Parser<'_> {
    fn peek(&self) -> Option<u8> {
        self.text.as_bytes().get(self.at).copied()
    }

    fn space(&mut self) {
        while self.peek().is_some_and(|b| b.is_ascii_whitespace()) {
            self.at += 1;
        }
    }

    fn expect(&mut self, byte: u8) -> Result<(), ()> {
        self.space();
        if self.peek() == Some(byte) {
            self.at += 1;
            Ok(())
        } else {
            Err(())
        }
    }

    /// A string; returns the range inside its quotes.
    fn string(&mut self) -> Result<Range<usize>, ()> {
        self.expect(b'"')?;
        let start = self.at;
        loop {
            match self.peek().ok_or(())? {
                b'"' => break,
                b'\\' => self.at += 2,
                _ => self.at += 1,
            }
        }
        let end = self.at;
        self.at += 1;
        Ok(start..end)
    }

    /// Reads one value. `path` is what to look for inside it (`None` when
    /// this value is only skipped). Returns the found string's range.
    fn value(&mut self, path: Option<&[&str]>) -> Result<Option<Range<usize>>, ()> {
        self.space();
        let mut found = None;
        match self.peek().ok_or(())? {
            b'{' => {
                self.at += 1;
                self.space();
                if self.peek() == Some(b'}') {
                    self.at += 1;
                    return Ok(None);
                }
                loop {
                    let key = self.string()?;
                    self.expect(b':')?;
                    let inner = match path {
                        Some([first, rest @ ..]) if &self.text[key] == *first => Some(rest),
                        _ => None,
                    };
                    let result = self.value(inner)?;
                    found = found.or(result);
                    self.space();
                    match self.peek() {
                        Some(b',') => self.at += 1,
                        Some(b'}') => {
                            self.at += 1;
                            break;
                        }
                        _ => return Err(()),
                    }
                }
            }
            b'[' => {
                self.at += 1;
                self.space();
                if self.peek() == Some(b']') {
                    self.at += 1;
                    return Ok(None);
                }
                loop {
                    self.value(None)?;
                    self.space();
                    match self.peek() {
                        Some(b',') => self.at += 1,
                        Some(b']') => {
                            self.at += 1;
                            break;
                        }
                        _ => return Err(()),
                    }
                }
            }
            b'"' => {
                let range = self.string()?;
                if path == Some(&[]) {
                    found = Some(range);
                }
            }
            _ => {
                while self.peek().is_some_and(|b| !matches!(b, b',' | b'}' | b']') && !b.is_ascii_whitespace()) {
                    self.at += 1;
                }
            }
        }
        Ok(found)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `.build.info` as documented (wowdev.wiki TACT), with the header of
    /// current clients.
    const BUILD_INFO: &str = "Branch!STRING:0|Active!DEC:1|Build Key!HEX:16|CDN Key!HEX:16|Install Key!HEX:16|IM Size!DEC:4|CDN Path!STRING:0|CDN Hosts!STRING:0|CDN Servers!STRING:0|Tags!STRING:0|Armadillo!STRING:0|Last Activated!STRING:0|Version!STRING:0|KeyRing!STRING:0|Product!STRING:0\n\
eu|1|404fc9d4e9ed7ce4ba5a95f9c4e2a7b1|bc770ae1|11ad7e2d||tpr/wow|eu.cdn.blizzard.com|http://eu.cdn.blizzard.com/?maxhosts=4|Windows x86_64 EU? enUS speech?:Windows x86_64 EU? enUS text?||2026-11-01T10:00:00Z|12.1.0.70100|3ca57fe7|wow\n\
eu|0|aaaa|bbbb|cccc||tpr/wow|eu.cdn.blizzard.com|||||1.0|x|wow_beta\n";

    /// `https://us.version.battle.net/wow/versions`, as fetched on 2026-11-26.
    const VERSIONS: &str = "Region!STRING:0|BuildConfig!HEX:16|CDNConfig!HEX:16|KeyRing!HEX:16|BuildId!DEC:4|VersionsName!String:0|ProductConfig!HEX:16\n\
## seqn = 4159108\n\
us|505802ef9c3ac9cfbaea9006ce9e464c|bc770ae1|3ca57fe7|70961|12.1.5.70961|53020d32\n\
eu|505802ef9c3ac9cfbaea9006ce9e464c|bc770ae1|3ca57fe7|70961|12.1.5.70961|53020d32\n";

    /// A `Battle.net.config` with the layout of this PC's file and a game entry.
    const CONFIG: &str = "{\r\n    \"Client\": {\r\n        \"AutoLogin\": \"true\"\r\n    },\r\n    \"Games\": {\r\n        \"battle_net\": {\r\n            \"Resumable\": \"false\",\r\n            \"ServerUid\": \"battle.net\"\r\n        },\r\n        \"prometheus\": {\r\n            \"AdditionalLaunchArguments\": \"-x \\\"y\\\"\",\r\n            \"AutoUpdate\": \"false\",\r\n            \"DownloadAllUpdates\": \"false\",\r\n            \"LastPlayed\": \"1759500000\",\r\n            \"ServerUid\": \"prometheus\"\r\n        }\r\n    },\r\n    \"User\": { \"AutoUpdate\": \"false\" }\r\n}\r\n";

    #[test]
    fn reads_the_installed_build() {
        let info = parse_build_info(BUILD_INFO, "wow_enus").unwrap();
        assert_eq!(info.region, "eu");
        assert_eq!(info.product, "wow");
        assert_eq!(info.build_key, "404fc9d4e9ed7ce4ba5a95f9c4e2a7b1");
        assert_eq!(info.version, "12.1.0.70100");
        assert_eq!(parse_build_info("## nothing\n", "wow"), None);
    }

    #[test]
    fn compares_with_the_newest_build() {
        let latest = parse_versions(VERSIONS, "eu").unwrap();
        assert_eq!(latest.version, "12.1.5.70961");
        let info = parse_build_info(BUILD_INFO, "wow").unwrap();
        assert!(info.needs_update(&latest));
        let current = BuildInfo { build_key: latest.build_config.to_uppercase(), ..info };
        assert!(!current.needs_update(&latest));
        // An unknown region falls back to us.
        assert_eq!(parse_versions(VERSIONS, "../x").unwrap().version, "12.1.5.70961");
        assert_eq!(parse_versions(VERSIONS, "kr"), None);
    }

    #[test]
    fn reads_the_build_from_an_install_record() {
        let game = product_db::parse_install(include_bytes!("fixtures/hearthstone.product.db")).unwrap();
        let agent = product_db::parse_database(include_bytes!("fixtures/agent.product.db"));
        let info = from_install(&game, "hs_beta", &agent).unwrap();
        assert_eq!(info.product, "hsb");
        assert_eq!(info.region, "us");
        assert_eq!(info.build_key, "db9bf1be15b694c65a3d16cf89c85b75");
        assert_eq!(info.version, "37.0.2.256589.255790");

        // The `us` row of https://us.version.battle.net/hsb/versions on 2026-11-26.
        let versions = "Region!STRING:0|BuildConfig!HEX:16|CDNConfig!HEX:16|KeyRing!HEX:16|BuildId!DEC:4|VersionsName!String:0|ProductConfig!HEX:16\n\
## seqn = 1\n\
us|db9bf1be15b694c65a3d16cf89c85b75|aaaa|bbbb|255790|37.0.2.256589.255790|cccc\n";
        let latest = parse_versions(versions, &info.region).unwrap();
        assert!(!info.needs_update(&latest));
        let newer = Latest { build_config: "0123456789abcdef0123456789abcdef".into(), ..latest };
        assert!(info.needs_update(&newer));

        // No code in any record: the table.
        let bare = product_db::Install { product: String::new(), ..game.clone() };
        assert_eq!(from_install(&bare, "hs_beta", &[]).unwrap().product, "hsb");
        assert_eq!(known_product("wow_enus").as_deref(), Some("wow"));
        assert_eq!(from_install(&bare, "unknown_game", &[]), None);
        // No region: us.
        let no_region = product_db::Install { region: String::new(), ..game };
        assert_eq!(from_install(&no_region, "hs_beta", &agent).unwrap().region, "us");
    }

    #[test]
    fn builds_only_safe_urls() {
        assert_eq!(versions_url("eu", "pro").as_deref(), Some("https://eu.version.battle.net/pro/versions"));
        assert_eq!(versions_url("evil.example/", "pro").as_deref(), Some("https://us.version.battle.net/pro/versions"));
        assert_eq!(versions_url("us", "pro/../x"), None);
    }

    #[test]
    fn finds_the_game_entry_by_server_uid() {
        assert_eq!(find_auto_update(CONFIG, "Prometheus"), Some(("prometheus".into(), Some("false".into()))));
        assert_eq!(find_auto_update(CONFIG, "battle.net"), Some(("battle_net".into(), None)));
        assert_eq!(find_auto_update(CONFIG, "wow_enus"), None);
    }

    #[test]
    fn changes_only_the_auto_update_value() {
        let on = with_auto_update(CONFIG, "prometheus", "false", "true").unwrap();
        let expected = CONFIG.replacen(
            "\"AutoUpdate\": \"false\",\r\n            \"Download",
            "\"AutoUpdate\": \"true\",\r\n            \"Download",
            1,
        );
        assert_eq!(on, expected);
        // The global "User.AutoUpdate" stays.
        assert!(on.contains("\"User\": { \"AutoUpdate\": \"false\" }"));
        // Only when the value is exactly "false".
        assert_eq!(with_auto_update(&on, "prometheus", "false", "true"), None);
        assert_eq!(with_auto_update(&on, "prometheus", "true", "false").as_deref(), Some(CONFIG));
        assert_eq!(with_auto_update(CONFIG, "battle_net", "false", "true"), None);
        assert_eq!(with_auto_update("{ broken", "prometheus", "false", "true"), None);
    }
}
