//! Choices that the app and the commands share. The file lives next to the worker catalog.
pub mod drafts;
pub mod templates;

/// Best-effort detection of credentials in command lines and paths.
pub fn contains_private_text(value: &str) -> bool {
    templates::private_text(value)
}

use crate::hosts_config::replace_file;
use anyhow::{Context, Result};
use serde_json::{Map, Value};
use std::path::{Path, PathBuf};

pub fn path(catalog: &Path) -> PathBuf {
    catalog.with_file_name("settings.json")
}

fn read(catalog: &Path) -> Result<Map<String, Value>> {
    let path = path(catalog);
    match std::fs::read(&path) {
        Ok(text) => {
            serde_json::from_slice(&text).with_context(|| format!("Cannot read {}", path.display()))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Map::new()),
        Err(e) => Err(e).with_context(|| format!("Cannot read {}", path.display())),
    }
}

/// Fleet uses Rex unless the file turns it off. A damaged file never stops a command.
pub fn rex(catalog: &Path) -> bool {
    read(catalog).map_or(true, |s| s.get("rex") != Some(&Value::Bool(false)))
}

/// MCP requires explicit consent. Missing, linked or damaged settings grant nothing.
pub fn mcp(catalog: &Path) -> bool {
    !path(catalog).is_symlink()
        && read(catalog).is_ok_and(|s| s.get("mcp") == Some(&Value::Bool(true)))
}

pub fn save_mcp(catalog: &Path, enabled: bool) -> Result<()> {
    save_switch(catalog, "mcp", enabled)
}

/// Keeps every other key. A damaged file stays as it is.
pub fn save_rex(catalog: &Path, enabled: bool) -> Result<()> {
    save_switch(catalog, "rex", enabled)
}

fn save_switch(catalog: &Path, key: &str, enabled: bool) -> Result<()> {
    let mut settings = read(catalog)?;
    settings.insert(key.into(), enabled.into());
    replace_file(&path(catalog), &settings)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn mcp_requires_explicit_consent_and_preserves_other_settings() {
        let dir = tempfile::tempdir().unwrap();
        let catalog = dir.path().join("hosts.json");
        assert!(!mcp(&catalog));
        for text in ["{", "{}", r#"{"mcp":"true"}"#, r#"{"rex":false}"#] {
            fs::write(path(&catalog), text).unwrap();
            assert!(!mcp(&catalog));
        }
        save_mcp(&catalog, true).unwrap();
        assert!(mcp(&catalog));
        assert!(!rex(&catalog));
        save_mcp(&catalog, false).unwrap();
        assert!(!mcp(&catalog));
        let linked = dir.path().join("linked.json");
        fs::write(&linked, r#"{"mcp":true}"#).unwrap();
        fs::remove_file(path(&catalog)).unwrap();
        std::os::unix::fs::symlink(linked, path(&catalog)).unwrap();
        assert!(!mcp(&catalog));
    }

    #[test]
    fn rex_stays_on_until_the_file_turns_it_off() {
        let dir = std::env::temp_dir().join(format!("fleet-settings-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let catalog = dir.join("hosts.json");
        assert!(rex(&catalog));
        save_rex(&catalog, false).unwrap();
        assert!(!rex(&catalog));
        save_rex(&catalog, true).unwrap();
        assert!(rex(&catalog));

        let file = path(&catalog);
        for (text, on) in [
            (r#"{"rex": false, "later": [1]}"#, false),
            (r#"{"later": [1]}"#, true),
            (r#"{"rex": "off"}"#, true),
        ] {
            fs::write(&file, text).unwrap();
            assert_eq!(rex(&catalog), on, "{text}");
        }
        fs::write(&file, r#"{"rex": false, "later": [1]}"#).unwrap();
        save_rex(&catalog, true).unwrap();
        let saved: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        assert_eq!(saved, serde_json::json!({"rex": true, "later": [1]}));

        for damaged in ["{", "[]", ""] {
            fs::write(&file, damaged).unwrap();
            assert!(rex(&catalog));
            assert!(save_rex(&catalog, false).is_err());
            assert_eq!(fs::read_to_string(&file).unwrap(), damaged);
        }
        fs::remove_file(&file).unwrap();
        std::os::unix::fs::symlink(dir.join("elsewhere"), &file).unwrap();
        assert!(save_rex(&catalog, false).is_err());
        assert!(!dir.join("elsewhere").exists());
        fs::remove_dir_all(&dir).unwrap();
    }
}
