//! Local, explicitly selected form fields. Never serialize a RunTaskRequest or launch history.
use crate::RunTaskRequest;
use crate::hosts_config::{edit_lock, replace_file};
use crate::monitor::{valid_groups, valid_locks};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::{ErrorKind, Read};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;

pub const MAX_TEMPLATES: usize = 32;
pub const MAX_NAME_CHARS: usize = 80;
const MAX_BYTES: u64 = 512 * 1024;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskTemplate {
    pub name: String,
    pub host: String,
    pub group: Option<String>,
    pub cwd: String,
    pub sync_local_dir: Option<String>,
    pub locks: Vec<String>,
    pub exclusive: bool,
    pub bg: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
}

impl TaskTemplate {
    // Capture, fallback permission and queue priority require a fresh decision for each launch.
    pub fn from_form(request: RunTaskRequest, include_command: bool) -> Self {
        Self {
            name: request.label.trim().to_owned(),
            host: request.host,
            group: request.groups.into_iter().next(),
            cwd: request.cwd,
            sync_local_dir: request.sync_local_dir,
            locks: request.locks,
            exclusive: request.exclusive,
            bg: request.bg,
            command: (include_command && !request.cmd.trim().is_empty()).then_some(request.cmd),
        }
    }

    pub fn valid(&self) -> bool {
        !self.name.trim().is_empty()
            && self.name.chars().count() <= MAX_NAME_CHARS
            && !self.host.is_empty()
            && valid_groups(self.group.as_slice())
            && valid_locks(&self.locks)
            && (!self.exclusive || self.locks.is_empty())
            && self
                .sync_local_dir
                .as_ref()
                .is_none_or(|v| !v.trim().is_empty())
            && [&self.name, &self.host, &self.cwd]
                .into_iter()
                .chain(self.sync_local_dir.iter())
                .chain(self.command.iter())
                .all(|v| v.len() <= 8192 && !v.chars().any(char::is_control))
    }

    // Best effort only. Commands always require explicit opt-in, even if this check passes.
    pub fn looks_private(&self) -> bool {
        [&self.name, &self.cwd]
            .into_iter()
            .chain(self.sync_local_dir.iter())
            .chain(self.command.iter())
            .any(|value| {
                // Match both environment names (AWS_SECRET_ACCESS_KEY) and CLI flags.
                let text = value.to_ascii_lowercase().replace('_', "-");
                [
                    "password=",
                    "passwd=",
                    "token=",
                    "secret=",
                    "api-key=",
                    "apikey=",
                    "access-key=",
                    "access-key-id=",
                    "private-key=",
                    "secret-key=",
                    "--password ",
                    "--passwd ",
                    "--token ",
                    "--access-token ",
                    "--api-key ",
                    "--apikey ",
                    "--access-key ",
                    "--secret-access-key ",
                    "--private-key ",
                    "--secret ",
                    "--secret-key ",
                    "--client-secret ",
                    "authorization:",
                    "bearer ",
                    "private key-----",
                ]
                .iter()
                .any(|key| text.contains(key))
                    || text.split_whitespace().any(|word| {
                        word.split_once("://").is_some_and(|(_, url)| {
                            url.split('/')
                                .next()
                                .is_some_and(|authority| authority.contains('@'))
                        })
                    })
            })
    }
}

fn check(items: &[TaskTemplate]) -> Result<()> {
    ensure!(items.len() <= MAX_TEMPLATES, "Too many templates");
    for (index, item) in items.iter().enumerate() {
        ensure!(
            item.valid()
                && !item.looks_private()
                && !items[..index].iter().any(|old| old.name == item.name),
            "Invalid template"
        );
    }
    Ok(())
}

pub fn load(catalog: &Path) -> Result<Vec<TaskTemplate>> {
    let path = catalog.with_extension("templates.json");
    ensure!(
        !path.parent().is_some_and(Path::is_symlink),
        "Linked directory"
    );
    let file = match File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
    {
        Ok(file) => file,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e.into()),
    };
    let meta = file.metadata()?;
    ensure!(
        meta.is_file()
            && meta.nlink() == 1
            && meta.uid() == unsafe { libc::geteuid() }
            && meta.mode() & 0o077 == 0
            && meta.len() <= MAX_BYTES,
        "Expected a private template file"
    );
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= MAX_BYTES, "Template file too large");
    let items: Vec<TaskTemplate> = serde_json::from_slice(&bytes)?;
    check(&items)?;
    Ok(items)
}

/// Leave room for the newline added by replace_file. The simulator shares this limit.
pub fn fits_file(items: &[TaskTemplate]) -> bool {
    serde_json::to_vec_pretty(items).is_ok_and(|bytes| bytes.len() < MAX_BYTES as usize)
}

/// Keep simultaneous edits, damaged files and newer formats intact.
pub fn save(catalog: &Path, previous: &[TaskTemplate], next: &[TaskTemplate]) -> Result<()> {
    check(next)?;
    ensure!(fits_file(next), "Templates too large");
    let path = catalog.with_extension("templates.json");
    let _lock = edit_lock(&path)?;
    ensure!(load(catalog)? == previous, "Templates changed");
    replace_file(&path, next)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::{PermissionsExt, symlink};

    fn task(cmd: &str) -> RunTaskRequest {
        RunTaskRequest {
            host: "studio".into(),
            groups: vec!["home".into(), "office".into()],
            label: "  Build  ".into(),
            cwd: String::new(),
            cmd: cmd.into(),
            bg: true,
            exclusive: false,
            locks: vec!["test-db".into()],
            sync_local_dir: Some("/project".into()),
            capture_changes: true,
            queue_priority: Some("high".into()),
            prefer_measured: true,
        }
    }

    #[test]
    fn private_file_contains_only_explicitly_saved_fields() {
        let home = tempfile::tempdir().unwrap();
        let catalog = home.path().join("hosts.json");
        let file = home.path().join("hosts.templates.json");
        let first = TaskTemplate::from_form(task("TOKEN=sensitive"), false);
        assert!(first.command.is_none());
        assert_eq!(first.name, "Build");
        assert_eq!(first.group.as_deref(), Some("home"));
        assert!(load(&catalog).unwrap().is_empty());
        assert!(!file.exists());
        save(&catalog, &[], std::slice::from_ref(&first)).unwrap();
        assert_eq!(fs::metadata(&file).unwrap().mode() & 0o777, 0o600);
        let text = fs::read_to_string(&file).unwrap();
        for field in [
            "sensitive",
            "command",
            "office",
            "capture_changes",
            "queue_priority",
            "prefer_measured",
        ] {
            assert!(!text.contains(field));
        }
        let items = load(&catalog).unwrap();
        assert!(items == [first]);
        let second = TaskTemplate::from_form(task("cargo test"), true);
        assert!(save(&catalog, &[], std::slice::from_ref(&second)).is_err());
        assert!(load(&catalog).unwrap() == items);
        save(&catalog, &items, std::slice::from_ref(&second)).unwrap();
        assert!(load(&catalog).unwrap() == [second.clone()]);
        save(&catalog, &[second], &[]).unwrap();
        assert!(load(&catalog).unwrap().is_empty());
    }

    #[test]
    fn unsafe_or_damaged_files_and_sensitive_templates_are_not_overwritten() {
        let home = tempfile::tempdir().unwrap();
        let catalog = home.path().join("hosts.json");
        let file = home.path().join("hosts.templates.json");
        let other = home.path().join("external.json");
        for cmd in [
            "API_TOKEN=value task",
            "AWS_SECRET_ACCESS_KEY=value task",
            "task --secret value",
            "task --SECRET=value",
            "task --secret-access-key value",
            "task --access_key=value",
            "task --client-secret value",
            "task --password abc",
            "curl https://a:b@host",
        ] {
            let item = TaskTemplate::from_form(task(cmd), true);
            assert!(save(&catalog, &[], &[item]).is_err());
            assert!(!file.exists());
        }
        assert!(!TaskTemplate::from_form(task("cargo test --test secrets"), true).looks_private());
        fs::write(&other, "[]").unwrap();
        fs::set_permissions(&other, fs::Permissions::from_mode(0o600)).unwrap();
        symlink(&other, &file).unwrap();
        assert!(load(&catalog).is_err());
        assert!(save(&catalog, &[], &[]).is_err());
        assert!(file.is_symlink());
        fs::remove_file(&file).unwrap();
        for (contents, mode) in [("[]", 0o644), ("{", 0o600), ("[{}]", 0o600)] {
            fs::write(&file, contents).unwrap();
            fs::set_permissions(&file, fs::Permissions::from_mode(mode)).unwrap();
            assert!(save(&catalog, &[], &[]).is_err());
            assert_eq!(fs::read_to_string(&file).unwrap(), contents);
        }
    }
}
