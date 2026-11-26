//! Battle.net's install records: `.product.db` in a game's folder (one
//! install), and the Agent's `C:\ProgramData\Battle.net\Agent\product.db`
//! (every install). Both are protobuf. The fields read here, from the real
//! files:
//!
//! - `ProductInstall`: 1 = uid (`hs_beta`), 2 = product code for the version
//!   list (`hsb`), 3 = settings, 4 = cached product state.
//! - settings: 1 = install folder, 2 = region (`us`).
//! - cached product state: 1 = base state, in which 7 = installed version
//!   (`37.0.2.256589.255790`) and 12 = active build key (32 hex digits).
//! - Agent database: 1 = one `ProductInstall` (repeated).
//!
//! Unknown fields are skipped. A file that is not valid protobuf gives no answer.

use std::path::{Path, PathBuf};

/// One install, as far as these fields go.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Install {
    pub uid: String,
    pub product: String,
    pub region: String,
    pub version: String,
    pub build_key: String,
}

/// A protobuf field value: bytes (string or message), or a number (not needed here).
enum Value<'a> {
    Number,
    Bytes(&'a [u8]),
}

/// The fields of a protobuf message, in file order. `None` when the bytes
/// are not a valid message.
fn fields(mut bytes: &[u8]) -> Option<Vec<(u64, Value<'_>)>> {
    let mut out = Vec::new();
    while !bytes.is_empty() {
        let key = varint(&mut bytes)?;
        let (field, kind) = (key >> 3, key & 7);
        let value = match kind {
            0 => varint(&mut bytes).map(|_| Value::Number)?,
            1 => take(&mut bytes, 8).map(|_| Value::Number)?,
            2 => {
                let len = usize::try_from(varint(&mut bytes)?).ok()?;
                Value::Bytes(take(&mut bytes, len)?)
            }
            5 => take(&mut bytes, 4).map(|_| Value::Number)?,
            _ => return None,
        };
        out.push((field, value));
    }
    Some(out)
}

fn varint(bytes: &mut &[u8]) -> Option<u64> {
    let mut value = 0u64;
    for shift in (0..64).step_by(7) {
        let (&byte, rest) = bytes.split_first()?;
        *bytes = rest;
        value |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Some(value);
        }
    }
    None
}

fn take<'a>(bytes: &mut &'a [u8], len: usize) -> Option<&'a [u8]> {
    if bytes.len() < len {
        return None;
    }
    let (head, rest) = bytes.split_at(len);
    *bytes = rest;
    Some(head)
}

/// The first bytes value of `field`.
fn bytes_of<'a>(fields: &[(u64, Value<'a>)], field: u64) -> Option<&'a [u8]> {
    fields.iter().find_map(|(f, v)| match v {
        Value::Bytes(b) if *f == field => Some(*b),
        _ => None,
    })
}

fn text_of(fields: &[(u64, Value<'_>)], field: u64) -> String {
    bytes_of(fields, field).and_then(|b| std::str::from_utf8(b).ok()).unwrap_or_default().to_string()
}

/// One `ProductInstall` message.
pub fn parse_install(bytes: &[u8]) -> Option<Install> {
    let top = fields(bytes)?;
    let settings = bytes_of(&top, 3).and_then(fields).unwrap_or_default();
    let state = bytes_of(&top, 4).and_then(fields).unwrap_or_default();
    let base = bytes_of(&state, 1).and_then(fields).unwrap_or_default();
    let build_key = text_of(&base, 12);
    let install = Install {
        uid: text_of(&top, 1),
        product: text_of(&top, 2),
        region: text_of(&settings, 2),
        version: text_of(&base, 7),
        build_key: if build_key.len() == 32 && build_key.chars().all(|c| c.is_ascii_hexdigit()) {
            build_key
        } else {
            String::new()
        },
    };
    (!install.uid.is_empty()).then_some(install)
}

/// Every install in the Agent's database.
pub fn parse_database(bytes: &[u8]) -> Vec<Install> {
    fields(bytes)
        .unwrap_or_default()
        .iter()
        .filter_map(|(field, value)| match value {
            Value::Bytes(b) if *field == 1 => parse_install(b),
            _ => None,
        })
        .collect()
}

/// The Agent's database of all installs.
pub fn agent_database() -> Option<PathBuf> {
    let path = PathBuf::from(std::env::var_os("ProgramData")?).join(r"Battle.net\Agent\product.db");
    path.is_file().then_some(path)
}

/// The install record in the game's folder (`.product.db`).
pub fn game_install(install_dir: &Path) -> Option<Install> {
    parse_install(&std::fs::read(install_dir.join(".product.db")).ok()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `C:\Program Files (x86)\Hearthstone\.product.db` from this PC (2026-11-26).
    const HEARTHSTONE: &[u8] = include_bytes!("fixtures/hearthstone.product.db");
    /// `C:\ProgramData\Battle.net\Agent\product.db` from this PC (2026-11-26).
    const AGENT: &[u8] = include_bytes!("fixtures/agent.product.db");

    #[test]
    fn reads_the_games_install_record() {
        let install = parse_install(HEARTHSTONE).unwrap();
        assert_eq!(install.uid, "hs_beta");
        assert_eq!(install.product, "hsb");
        assert_eq!(install.region, "us");
        assert_eq!(install.version, "37.0.2.256589.255790");
        assert_eq!(install.build_key, "db9bf1be15b694c65a3d16cf89c85b75");
    }

    #[test]
    fn reads_every_install_in_the_agent_database() {
        let installs = parse_database(AGENT);
        let pairs: Vec<(&str, &str)> = installs.iter().map(|i| (i.uid.as_str(), i.product.as_str())).collect();
        assert_eq!(pairs, [("agent", "agent"), ("battle.net", "bna"), ("hs_beta", "hsb")]);
        assert_eq!(installs[2].build_key, "db9bf1be15b694c65a3d16cf89c85b75");
    }

    #[test]
    fn broken_bytes_give_no_answer() {
        assert_eq!(parse_install(&HEARTHSTONE[..40]), None);
        assert_eq!(parse_install(&[0xff]), None);
        assert!(parse_database(&[0x0a, 0x80]).is_empty());
    }
}
