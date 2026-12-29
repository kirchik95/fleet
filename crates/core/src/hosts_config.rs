use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

pub const PROJECT_DENIED: &str = "policy: project sync not allowed by allowed_projects";

fn default_max_jobs() -> u32 {
    2
}

fn default_busy_cpu_pct() -> f64 {
    400.0
}

fn default_min_free_ram_gb() -> f64 {
    2.5
}

fn default_min_free_disk_gb() -> f64 {
    15.0
}

fn default_overflow_priority() -> u32 {
    5
}

/// The keys of a catalog entry that Fleet reads, as `hosts.json` spells them.
pub const HOST_KEYS: &[&str] = &[
    "name",
    "display_name",
    "short_name",
    "primary",
    "aliases",
    "ssh",
    "rex",
    "os",
    "arch",
    "cpu_model",
    "docker",
    "role",
    "capabilities",
    "protected_containers",
    "protected_services",
    "allowed_projects",
    "max_jobs",
    "fleet_policy",
    "busy_cpu_pct",
    "min_free_ram_gb",
    "min_free_disk_gb",
    "overflow_priority",
];

/// The known key that `key` most likely misspells. Files may hold custom keys, so only
/// a near match counts: another letter case or separator, or one changed, missing,
/// extra or swapped character in a key of five or more characters.
pub fn misspelled<'a>(key: &str, known: &[&'a str]) -> Option<&'a str> {
    let plain = |s: &str| -> Vec<u8> {
        s.bytes()
            .filter(u8::is_ascii_alphanumeric)
            .map(|c| c.to_ascii_lowercase())
            .collect()
    };
    if known.contains(&key) {
        return None;
    }
    let typed = plain(key);
    known.iter().copied().find(|name| {
        let name = plain(name);
        typed == name || (name.len() >= 5 && one_edit(&typed, &name))
    })
}

fn one_edit(a: &[u8], b: &[u8]) -> bool {
    let (long, short) = if a.len() >= b.len() { (a, b) } else { (b, a) };
    let same = long.iter().zip(short).take_while(|(x, y)| x == y).count();
    match long.len() - short.len() {
        0 if same == long.len() => false,
        0 => {
            long[same + 1..] == short[same + 1..]
                || (same + 1 < long.len()
                    && long[same] == short[same + 1]
                    && long[same + 1] == short[same]
                    && long[same + 2..] == short[same + 2..])
        }
        1 => long[same + 1..] == short[same..],
        _ => false,
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct HostConfig {
    pub name: String,
    /// A label for people. `name` stays the key of jobs, statistics and agents.
    #[serde(
        default,
        deserialize_with = "optional_alias",
        skip_serializing_if = "String::is_empty"
    )]
    pub display_name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub short_name: String,
    #[serde(default)]
    pub primary: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub aliases: Vec<String>,
    #[serde(default)]
    pub ssh: String,
    #[serde(default, deserialize_with = "optional_alias")]
    pub rex: String,
    #[serde(default)]
    pub os: String,
    #[serde(default)]
    pub arch: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub cpu_model: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub docker: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub role: String,
    #[serde(default)]
    pub capabilities: Vec<String>,
    #[serde(default)]
    pub protected_containers: Vec<String>,
    #[serde(default)]
    pub protected_services: Vec<String>,
    /// Omitted permits every local source. An explicit empty list disables all project copies.
    #[serde(
        default,
        deserialize_with = "project_paths",
        skip_serializing_if = "Option::is_none"
    )]
    pub allowed_projects: Option<Vec<PathBuf>>,
    #[serde(default = "default_max_jobs")]
    pub max_jobs: u32,
    #[serde(default, skip_serializing_if = "crate::policy::Policy::is_default")]
    pub fleet_policy: crate::policy::Policy,
    #[serde(default = "default_busy_cpu_pct")]
    pub busy_cpu_pct: f64,
    #[serde(default = "default_min_free_ram_gb")]
    pub min_free_ram_gb: f64,
    #[serde(default = "default_min_free_disk_gb")]
    pub min_free_disk_gb: f64,
    #[serde(default = "default_overflow_priority")]
    pub overflow_priority: u32,
    /// Preserves custom keys that may already exist in `hosts.json`.
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

impl HostConfig {
    /// Compare physical source directories, never labels, basenames, Git remotes or prefixes.
    /// Stored paths are fixed. If a folder becomes a symlink, its target gets no new access.
    pub fn allows_project(&self, source: &Path) -> bool {
        let Some(allowed) = &self.allowed_projects else {
            return true;
        };
        !allowed.is_empty()
            && source.is_absolute()
            && source
                .canonicalize()
                .is_ok_and(|dir| dir.is_dir() && allowed.contains(&dir))
    }

    /// Custom keys of this entry that look like a misspelled Fleet key, with that key.
    pub fn misspelled_keys(&self) -> Vec<(&str, &'static str)> {
        let mut keys: Vec<_> = self
            .extra
            .keys()
            .filter_map(|key| Some((key.as_str(), misspelled(key, HOST_KEYS)?)))
            .collect();
        // The order of keys in a JSON object depends on how the binary was built.
        keys.sort();
        keys
    }

    /// The label chosen by the operator, or the worker name.
    pub fn title(&self) -> &str {
        display_title(&self.display_name, &self.name)
    }

    /// True for every spelling that commands accept for this worker.
    pub fn matches(&self, alias: &str) -> bool {
        let wanted = alias.trim();
        !wanted.is_empty()
            && ([&self.name, &self.ssh, &self.rex]
                .into_iter()
                .chain(&self.aliases)
                .any(|own| own.eq_ignore_ascii_case(wanted))
                // Labels can use any script, so ASCII folding is not enough.
                || self.display_name.to_lowercase() == wanted.to_lowercase())
    }
}

pub(crate) fn display_title<'a>(label: &'a str, name: &'a str) -> &'a str {
    if label.trim().is_empty() { name } else { label }
}

// A catalog can explicitly disable Rex with null. Preserve it in the source JSON.
fn optional_alias<'de, D: serde::Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    Ok(Option::<String>::deserialize(d)?.unwrap_or_default())
}

// An explicit null must never become unrestricted access. A missing volume, on the
// other hand, must not prevent monitoring or looking up existing jobs.
fn project_paths<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Vec<PathBuf>>, D::Error> {
    use serde::de::Error as _;
    let paths = Vec::<PathBuf>::deserialize(d)
        .map_err(|e| D::Error::custom(format!("Invalid allowed_projects: {e}")))?;
    if paths.iter().any(|path| {
        !path.is_absolute()
            || path.file_name().is_none()
            || path
                .components()
                .any(|c| c == std::path::Component::ParentDir)
    }) {
        return Err(D::Error::custom(
            "allowed_projects requires absolute project directories",
        ));
    }
    Ok(Some(paths))
}

impl Default for HostConfig {
    fn default() -> Self {
        Self {
            name: String::new(),
            display_name: String::new(),
            short_name: String::new(),
            primary: false,
            aliases: Vec::new(),
            ssh: String::new(),
            rex: String::new(),
            os: "linux".to_string(),
            arch: "x86_64".to_string(),
            cpu_model: String::new(),
            docker: String::new(),
            role: String::new(),
            capabilities: Vec::new(),
            protected_containers: Vec::new(),
            protected_services: Vec::new(),
            allowed_projects: None,
            max_jobs: default_max_jobs(),
            fleet_policy: Default::default(),
            busy_cpu_pct: default_busy_cpu_pct(),
            min_free_ram_gb: default_min_free_ram_gb(),
            min_free_disk_gb: default_min_free_disk_gb(),
            overflow_priority: 0,
            extra: serde_json::Map::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct HostProbeInfo {
    pub os: String,
    pub arch: String,
    pub cores: u32,
    pub cpu_model: String,
    pub ram_total_gb: f64,
    pub docker: String,
    pub has_rsync: bool,
    pub capabilities: Vec<String>,
    pub suggested_max_jobs: u32,
}

pub fn load_host_configs_from(path: &Path) -> Result<Vec<HostConfig>> {
    Ok(read_catalog(path)?.1)
}

// Keep the original JSON for edits. Defaults such as busy_cpu_pct can depend on worker hardware.
// Writing all deserialized defaults back would silently change unrelated hosts.
pub(crate) fn read_catalog(path: &Path) -> Result<(Vec<serde_json::Value>, Vec<HostConfig>)> {
    reject_linked_catalog(path)?;
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok((vec![], vec![])),
        Err(e) => return Err(e).with_context(|| format!("Failed to read {}", path.display())),
    };
    let rows: Vec<serde_json::Value> = serde_json::from_str(&text)
        .with_context(|| format!("Failed to parse {}", path.display()))?;
    let mut hosts: Vec<HostConfig> = rows
        .iter()
        .cloned()
        .map(serde_json::from_value)
        .collect::<Result<_, _>>()
        .with_context(|| format!("Invalid host in {}", path.display()))?;
    for h in &mut hosts {
        h.fleet_policy
            .validate()
            .with_context(|| format!("Invalid policy for {}", h.name))?;
        if h.ssh.trim().is_empty() {
            h.ssh = h.name.clone();
        }
        if h.os.trim().is_empty() {
            h.os = "linux".to_string();
        }
    }
    Ok((rows, hosts))
}

pub fn save_host_configs_to(path: &Path, hosts: &[HostConfig]) -> Result<()> {
    write_catalog(path, hosts)
}

fn reject_linked_catalog(path: &Path) -> Result<()> {
    if path.is_symlink() || path.parent().is_some_and(Path::is_symlink) {
        bail!("Refusing to use a linked catalog");
    }
    Ok(())
}

fn write_catalog<T: Serialize>(path: &Path, hosts: &[T]) -> Result<()> {
    if hosts.is_empty() {
        bail!("hosts.json must contain at least one machine");
    }
    replace_file(path, hosts)
}

/// A new directory is private. The mode of an existing one belongs to the user.
fn create_parent(path: &Path) -> Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        let mut builder = fs::DirBuilder::new();
        builder
            .mode(0o700)
            .recursive(true)
            .create(parent)
            .with_context(|| format!("Failed to create {}", parent.display()))?;
    }
    Ok(())
}

/// Readers see the old or the new file and never a part of it.
pub(crate) fn replace_file<T: Serialize + ?Sized>(path: &Path, data: &T) -> Result<()> {
    reject_linked_catalog(path)?;
    create_parent(path)?;

    let mut json = serde_json::to_string_pretty(data)
        .with_context(|| format!("Serialize {}", path.display()))?;
    json.push('\n');

    let tmp_name = format!(
        ".{}.tmp.{}",
        path.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("hosts.json"),
        std::process::id()
    );
    let tmp_path = path.with_file_name(tmp_name);
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    use std::os::unix::fs::OpenOptionsExt;
    options.mode(0o600);
    let mut file = options
        .open(&tmp_path)
        .with_context(|| format!("Failed to create {}", tmp_path.display()))?;
    if let Err(err) = file
        .write_all(json.as_bytes())
        .and_then(|_| fs::rename(&tmp_path, path))
    {
        let _ = fs::remove_file(&tmp_path);
        return Err(err).with_context(|| format!("Failed to replace {}", path.display()));
    }
    Ok(())
}

/// Serialize read-modify-write across the app and separate CLI invocations.
pub(crate) fn edit_lock(path: &Path) -> Result<fs::File> {
    reject_linked_catalog(path)?;
    create_parent(path)?;
    let file = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path.with_extension("fleet-lock"))?;
    // A concurrent fork can briefly inherit the previous lock before exec.
    for _ in 0..50 {
        if file.try_lock().is_ok() {
            return Ok(file);
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    file.try_lock()
        .context("Catalog is being edited. Try again")?;
    Ok(file)
}

pub fn update_policy(path: &Path, original: &HostConfig, next: &HostConfig) -> Result<()> {
    let _guard = edit_lock(path)?;
    let (mut raw, hosts) = read_catalog(path)?;
    let i = hosts
        .iter()
        .position(|h| h == original)
        .context("Machine changed. Refresh settings")?;
    if next.name != original.name || next.ssh != original.ssh {
        bail!("Cannot change worker identity")
    }
    next.fleet_policy.validate()?;
    let row = &mut raw[i];
    if original.fleet_policy != next.fleet_policy {
        row["fleet_policy"] = serde_json::to_value(&next.fleet_policy)?;
    }
    if original.allowed_projects != next.allowed_projects {
        if let Some(paths) = &next.allowed_projects {
            row["allowed_projects"] = serde_json::to_value(paths)?;
        } else {
            row.as_object_mut()
                .context("Invalid host entry")?
                .remove("allowed_projects");
        }
    }
    if original.max_jobs != next.max_jobs {
        row["max_jobs"] = next.max_jobs.into();
    }
    if original.min_free_ram_gb != next.min_free_ram_gb {
        row["min_free_ram_gb"] = next.min_free_ram_gb.into();
    }
    if original.min_free_disk_gb != next.min_free_disk_gb {
        row["min_free_disk_gb"] = next.min_free_disk_gb.into();
    }
    write_catalog(path, &raw)
}

pub fn add_host_config_to(path: &Path, mut host: HostConfig) -> Result<Vec<HostConfig>> {
    let _guard = edit_lock(path)?;
    host.name = host.name.trim().to_string();
    host.ssh = host.ssh.trim().to_string();
    host.short_name = host.short_name.trim().to_string();
    host.rex = host.rex.trim().to_string();
    host.role = host.role.trim().to_string();
    host.cpu_model = host.cpu_model.trim().to_string();
    host.docker = host.docker.trim().to_string();
    host.os = host.os.trim().to_ascii_lowercase();
    host.arch = host.arch.trim().to_ascii_lowercase();

    validate_host_name(&host.name)?;
    if host.ssh.is_empty() {
        host.ssh = host.name.clone();
    }
    validate_ssh_target(&host.ssh)?;

    let (mut rows, mut hosts) = read_catalog(path)?;
    if hosts
        .iter()
        .any(|existing| existing.name.eq_ignore_ascii_case(&host.name))
    {
        bail!("Host '{}' already exists in hosts.json", host.name);
    }
    // Commands accept every spelling of a worker: its name, label, aliases, SSH and Rex names.
    // `--host auto` skips a worker whose name also means another one.
    host.display_name = clean_label(&host.display_name, &host.name)?;
    for wanted in [&host.name, &host.display_name] {
        if let Some(other) = hosts.iter().find(|h| h.matches(wanted)) {
            bail!("'{wanted}' already refers to machine {}", other.name);
        }
    }
    if let Some(other) = hosts.iter().find(|h| host.matches(&h.name)) {
        bail!(
            "'{0}' already refers to machine {0}. Use another SSH or Rex name",
            other.name
        );
    }

    if host.short_name.is_empty() {
        host.short_name = derive_short_name(&host.name);
    }
    let mut seen_caps = HashSet::new();
    host.capabilities = host
        .capabilities
        .into_iter()
        .map(|c| c.trim().to_ascii_lowercase())
        .filter(|c| !c.is_empty() && seen_caps.insert(c.clone()))
        .collect();
    if host.capabilities.is_empty() {
        host.capabilities = default_capabilities(&host.os, &host.arch, &host.docker, 0.0);
    }

    if host.primary {
        for (row, existing) in rows.iter_mut().zip(&mut hosts) {
            if existing.primary {
                row["primary"] = false.into();
                existing.primary = false;
            }
        }
        host.overflow_priority = 10;
    } else {
        host.overflow_priority = hosts
            .iter()
            .filter(|h| !h.primary)
            .map(|h| h.overflow_priority)
            .max()
            .unwrap_or(0)
            + 1;
    }

    rows.push(serde_json::to_value(&host)?);
    hosts.push(host);
    write_catalog(path, &rows)?;
    Ok(hosts)
}

pub fn remove_host_config_from(path: &Path, name: &str) -> Result<Vec<HostConfig>> {
    let _guard = edit_lock(path)?;
    let target = name.trim();
    if target.is_empty() {
        bail!("Host name is empty");
    }
    let (mut rows, mut hosts) = read_catalog(path)?;
    if hosts.len() <= 1 {
        bail!("Cannot remove the last machine from hosts.json");
    }
    let before = hosts.len();
    hosts.retain(|h| !h.name.eq_ignore_ascii_case(target));
    if hosts.len() == before {
        bail!("Host '{target}' not found in hosts.json");
    }
    rows.retain(|row| {
        !row["name"]
            .as_str()
            .is_some_and(|n| n.eq_ignore_ascii_case(target))
    });
    write_catalog(path, &rows)?;
    Ok(hosts)
}

/// Apply only this membership change to the latest catalog, retaining other labels and keys.
pub fn set_worker_group(
    path: &Path,
    name: &str,
    group: &str,
    member: bool,
) -> Result<Vec<HostConfig>> {
    if !crate::monitor::valid_groups(&[group.to_owned()]) {
        bail!("Invalid worker group");
    }
    let _guard = edit_lock(path)?;
    let (mut rows, mut hosts) = read_catalog(path)?;
    let i = hosts
        .iter()
        .position(|h| h.name == name)
        .with_context(|| format!("Host '{name}' not found in hosts.json"))?;
    let label = format!("group:{group}");
    let capabilities = &mut hosts[i].capabilities;
    if capabilities.contains(&label) != member {
        if member {
            capabilities.push(label);
        } else {
            capabilities.retain(|cap| cap != &label);
        }
        rows[i]["capabilities"] = serde_json::to_value(capabilities)?;
        write_catalog(path, &rows)?;
    }
    Ok(hosts)
}

/// Change the label and the menu bar code. The worker name, its jobs and its history stay as is.
pub fn rename_host_config_to(
    path: &Path,
    name: &str,
    label: &str,
    short_name: &str,
) -> Result<Vec<HostConfig>> {
    let _guard = edit_lock(path)?;
    let (mut rows, mut hosts) = read_catalog(path)?;
    let i = hosts
        .iter()
        .position(|h| h.name == name)
        .with_context(|| format!("Host '{name}' not found in hosts.json"))?;
    let label = clean_label(label, name)?;
    if let Some(other) = hosts
        .iter()
        .enumerate()
        .find_map(|(k, h)| (k != i && h.matches(&label)).then_some(h))
    {
        bail!("'{label}' already refers to machine {}", other.name);
    }
    let mut short = short_name.trim().to_owned();
    if short.is_empty() {
        short = derive_short_name(name);
    }
    if short.chars().count() > 8 || short.chars().any(|c| c.is_whitespace() || c.is_control()) {
        bail!("Menu bar code must be 8 characters or fewer, without spaces");
    }
    let row = rows[i].as_object_mut().context("Invalid host entry")?;
    if label.is_empty() {
        row.remove("display_name");
    } else {
        row.insert("display_name".into(), label.clone().into());
    }
    if hosts[i].short_name != short {
        row.insert("short_name".into(), short.clone().into());
    }
    hosts[i].display_name = label;
    hosts[i].short_name = short;
    write_catalog(path, &rows)?;
    Ok(hosts)
}

/// An empty label, or one equal to the worker name, restores the original name.
fn clean_label(label: &str, name: &str) -> Result<String> {
    let label = label.trim();
    if label == name {
        return Ok(String::new());
    }
    if label.chars().count() > 64 {
        bail!("Machine name must be 64 characters or fewer");
    }
    if label.starts_with('-') || label.chars().any(char::is_control) {
        bail!("Machine name cannot start with '-' or contain control characters");
    }
    if label.eq_ignore_ascii_case("auto") {
        bail!("'auto' is reserved for automatic selection");
    }
    Ok(label.to_owned())
}

/// Save the order of machines. Entries missing from `order` stay in their positions, so a
/// machine added by another client meanwhile is never lost or moved.
pub fn reorder_host_configs_to(path: &Path, order: &[String]) -> Result<Vec<HostConfig>> {
    let _guard = edit_lock(path)?;
    let (rows, hosts) = read_catalog(path)?;
    let rank = |host: &HostConfig| order.iter().position(|name| *name == host.name);
    let slots: Vec<_> = (0..hosts.len())
        .filter(|&i| rank(&hosts[i]).is_some())
        .collect();
    let mut listed = slots.clone();
    listed.sort_by_key(|&i| rank(&hosts[i]));
    if listed == slots {
        return Ok(hosts);
    }
    let (mut next_rows, mut next_hosts) = (rows.clone(), hosts.clone());
    for (&to, from) in slots.iter().zip(listed) {
        next_rows[to] = rows[from].clone();
        next_hosts[to] = hosts[from].clone();
    }
    write_catalog(path, &next_rows)?;
    Ok(next_hosts)
}

pub fn validate_host_name(name: &str) -> Result<()> {
    if name.is_empty() {
        bail!("Host name is required");
    }
    if name.len() > 64 {
        bail!("Host name must be 64 characters or fewer");
    }
    if name.starts_with('-') {
        bail!("Host name cannot start with '-'");
    }
    if !name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
    {
        bail!("Host name may contain only ASCII letters, digits, '.', '_', '-'");
    }
    Ok(())
}

/// Rex display names are passed as a single argument to -S. Internal spaces are valid.
pub fn valid_rex_alias(alias: &str) -> bool {
    !alias.is_empty()
        && alias == alias.trim()
        && !alias.starts_with('-')
        && !alias.chars().any(char::is_control)
}

pub fn validate_ssh_target(ssh: &str) -> Result<()> {
    if ssh.is_empty() {
        bail!("SSH alias or host is required");
    }
    if ssh.starts_with('-') {
        bail!("SSH target cannot start with '-'");
    }
    if ssh.chars().any(|c| c.is_whitespace() || c.is_control()) {
        bail!("SSH target cannot contain whitespace");
    }
    Ok(())
}

/// Derives a compact 2–3 character uppercase menu-bar/badge code from a host name.
/// Examples: `mac4` -> `M4`, `worker-3` -> `W3`, `gpu-box` -> `GPU`, `homepc` -> `HOM`.
pub fn derive_short_name(name: &str) -> String {
    let trimmed = name.trim();
    let digits_at = trimmed.trim_end_matches(|c: char| c.is_ascii_digit()).len();
    let trailing_digits = &trimmed[digits_at..];
    if (1..=2).contains(&trailing_digits.len())
        && let Some(first_alpha) = trimmed.chars().find(|c| c.is_ascii_alphabetic())
    {
        return format!("{}{}", first_alpha.to_ascii_uppercase(), trailing_digits);
    }
    let letters: String = trimmed
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(3)
        .map(|c| c.to_ascii_uppercase())
        .collect();
    if letters.is_empty() {
        "HST".to_string()
    } else {
        letters
    }
}

pub fn default_capabilities(os: &str, arch: &str, docker: &str, ram_total_gb: f64) -> Vec<String> {
    let mut caps = Vec::new();
    if !os.is_empty() {
        caps.push(os.to_ascii_lowercase());
    }
    if !arch.is_empty() {
        caps.push(arch.to_ascii_lowercase());
    }
    if !docker.is_empty() {
        caps.push("docker".to_string());
    }
    if os.eq_ignore_ascii_case("macos") && arch.eq_ignore_ascii_case("arm64") {
        caps.push("fast-single-core".to_string());
    }
    if ram_total_gb >= 32.0 {
        caps.push("heavy-ram".to_string());
    }
    caps
}

/// Arguments of every `key` line in SSH config text.
fn directive<'a>(text: &'a str, key: &str) -> impl Iterator<Item = &'a str> {
    text.lines()
        .filter_map(move |line| {
            let mut words = line.split('#').next()?.split_whitespace();
            words.next()?.eq_ignore_ascii_case(key).then_some(words)
        })
        .flatten()
}

/// Parses concrete (non-wildcard, non-negated) `Host` aliases from SSH config text.
pub fn parse_ssh_config_aliases(content: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for token in directive(content, "Host") {
        if token.starts_with('!') || token.contains('*') || token.contains('?') {
            continue;
        }
        let lower = token.to_ascii_lowercase();
        if seen.insert(lower) {
            out.push(token.to_string());
        }
    }
    out
}

/// Suggestions only. Never read or expand the operator's SSH configuration in the simulator.
pub fn list_available_ssh_aliases(configured: &[HostConfig]) -> Vec<String> {
    ["demo-linux", "demo-mac", "demo-slow", "demo-offline"]
        .into_iter()
        .filter(|alias| {
            !configured
                .iter()
                .any(|h| h.name.eq_ignore_ascii_case(alias) || h.ssh.eq_ignore_ascii_case(alias))
        })
        .map(str::to_string)
        .collect()
}

/// Lists concrete SSH aliases from `~/.ssh/config` (and one level of `Include`),
/// excluding hosts already present in `configured`.
pub(crate) fn live_ssh_aliases(configured: &[HostConfig]) -> Vec<String> {
    let home = match std::env::var("HOME") {
        Ok(h) if !h.is_empty() => PathBuf::from(h),
        _ => return Vec::new(),
    };
    let ssh_dir = home.join(".ssh");
    let config_path = ssh_dir.join("config");
    let Ok(main_text) = fs::read_to_string(&config_path) else {
        return Vec::new();
    };

    let mut existing: HashSet<String> = HashSet::new();
    for h in configured {
        existing.insert(h.name.to_ascii_lowercase());
        existing.insert(h.ssh.to_ascii_lowercase());
        for alias in &h.aliases {
            existing.insert(alias.to_ascii_lowercase());
        }
    }

    let mut aliases = parse_ssh_config_aliases(&main_text);

    // Also inspect simple `Include <path>` directives inside ~/.ssh/config.
    for pattern in directive(&main_text, "Include") {
        let resolved = if pattern.starts_with('/') || pattern.starts_with('~') {
            if let Some(rest) = pattern.strip_prefix("~/") {
                home.join(rest)
            } else {
                PathBuf::from(pattern)
            }
        } else {
            ssh_dir.join(pattern)
        };
        if resolved.is_file()
            && let Ok(inc_text) = fs::read_to_string(&resolved)
        {
            aliases.extend(parse_ssh_config_aliases(&inc_text));
        }
    }

    let mut seen = HashSet::new();
    aliases
        .into_iter()
        .filter(|a| {
            let low = a.to_ascii_lowercase();
            !existing.contains(&low) && seen.insert(low)
        })
        .collect()
}

/// Read-only POSIX shell probe used when adding a new host from Fleet.app.
pub const NEW_HOST_PROBE_SCRIPT: &str = r#"
export PATH="/opt/homebrew/bin:/usr/local/bin:$HOME/.local/bin:$PATH"
OS="$(uname -s 2>/dev/null || echo unknown)"
ARCH="$(uname -m 2>/dev/null || echo unknown)"
if [ "$OS" = "Darwin" ]; then
  CORES="$(sysctl -n hw.ncpu 2>/dev/null || echo 1)"
  MEM_BYTES="$(sysctl -n hw.memsize 2>/dev/null || echo 0)"
  CPU="$(sysctl -n machdep.cpu.brand_string 2>/dev/null || echo '')"
else
  CORES="$(nproc 2>/dev/null || getconf _NPROCESSORS_ONLN 2>/dev/null || echo 1)"
  MEM_KB="$(awk '/^MemTotal:/ {print $2; exit}' /proc/meminfo 2>/dev/null || echo 0)"
  MEM_BYTES="$((MEM_KB * 1024))"
  CPU="$(awk -F: '/^model name/ {gsub(/^[ \t]+/, "", $2); print $2; exit}' /proc/cpuinfo 2>/dev/null || echo '')"
fi
DOCKER=""
if command -v docker >/dev/null 2>&1; then
  CTX="$(docker context show 2>/dev/null || echo '')"
  case "$CTX" in
    *colima*) DOCKER="colima" ;;
    *desktop*) DOCKER="docker-desktop" ;;
    *)
      if [ "$OS" = "Darwin" ]; then
        if command -v colima >/dev/null 2>&1; then DOCKER="colima"; else DOCKER="docker-desktop"; fi
      else
        DOCKER="native"
      fi
      ;;
  esac
fi
RSYNC=0
if command -v rsync >/dev/null 2>&1; then RSYNC=1; fi
MISSING=""
if ! command -v bash >/dev/null 2>&1; then
  MISSING="Bash"
elif ! command -v sha256sum >/dev/null 2>&1 && ! command -v shasum >/dev/null 2>&1; then
  MISSING="sha256sum or shasum"
fi
printf 'OS=%s\nARCH=%s\nCORES=%s\nMEM_BYTES=%s\nCPU=%s\nDOCKER=%s\nRSYNC=%s\nMISSING=%s\n' \
  "$OS" "$ARCH" "$CORES" "$MEM_BYTES" "$CPU" "$DOCKER" "$RSYNC" "$MISSING"
"#;

pub fn parse_new_host_probe(stdout: &str) -> Result<HostProbeInfo> {
    let mut raw_os = String::new();
    let mut raw_arch = String::new();
    let mut cores: u32 = 0;
    let mut mem_bytes: u64 = 0;
    let mut raw_cpu = String::new();
    let mut docker = String::new();
    let mut has_rsync = false;

    for line in stdout.lines() {
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let v = v.trim();
        match k.trim() {
            "OS" => raw_os = v.to_string(),
            "ARCH" => raw_arch = v.to_string(),
            "CORES" => cores = v.parse().unwrap_or(0),
            "MEM_BYTES" => mem_bytes = v.parse().unwrap_or(0),
            "CPU" => raw_cpu = v.to_string(),
            "DOCKER" => docker = v.to_string(),
            "RSYNC" => has_rsync = v == "1",
            // Without these a job starts, never reports back and looks stuck.
            "MISSING" if !v.is_empty() => {
                bail!(
                    "The machine has no {v}. Fleet needs it to run jobs. Install it and try again"
                )
            }
            _ => {}
        }
    }

    if raw_os.is_empty() {
        bail!("Unexpected probe output from remote host");
    }

    let os = match raw_os.to_ascii_lowercase().as_str() {
        "darwin" => "macos".to_string(),
        "linux" => "linux".to_string(),
        other => other.to_string(),
    };
    let arch = match raw_arch.to_ascii_lowercase().as_str() {
        "aarch64" | "arm64" => "arm64".to_string(),
        "x86_64" | "amd64" => "x86_64".to_string(),
        other => other.to_string(),
    };
    let cores = cores.max(1);
    let ram_total_gb = (mem_bytes as f64) / (1024.0 * 1024.0 * 1024.0);
    let cpu_model = shorten_cpu_model(&raw_cpu, cores);
    let capabilities = default_capabilities(&os, &arch, &docker, ram_total_gb);
    let suggested_max_jobs = if os == "linux" {
        (cores / 3).clamp(2, 6)
    } else {
        (cores / 4).clamp(2, 4)
    };

    Ok(HostProbeInfo {
        os,
        arch,
        cores,
        cpu_model,
        ram_total_gb,
        docker,
        has_rsync,
        capabilities,
        suggested_max_jobs,
    })
}

fn shorten_cpu_model(raw: &str, cores: u32) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return format!("{cores}c");
    }
    if let Some(rest) = trimmed.strip_prefix("Apple ") {
        return rest.trim().to_string();
    }
    for token in trimmed.split_whitespace() {
        if token.starts_with("i9-")
            || token.starts_with("i7-")
            || token.starts_with("i5-")
            || token.starts_with("i3-")
        {
            return token.trim_end_matches(',').to_string();
        }
    }
    let cleaned = trimmed
        .replace("(R)", "")
        .replace("(TM)", "")
        .replace("CPU ", "");
    let compact: Vec<&str> = cleaned.split_whitespace().take(3).collect();
    if compact.is_empty() {
        format!("{cores}c")
    } else {
        compact.join(" ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_near_match_of_a_fleet_key_counts_as_misspelled() {
        for (typed, known) in [
            ("max_job", "max_jobs"),
            ("max_jobss", "max_jobs"),
            ("max_jops", "max_jobs"),
            ("mxa_jobs", "max_jobs"),
            ("maxJobs", "max_jobs"),
            ("Max-Jobs", "max_jobs"),
            ("SSH", "ssh"),
            ("capabilties", "capabilities"),
            ("displayname", "display_name"),
        ] {
            assert_eq!(misspelled(typed, HOST_KEYS), Some(known), "{typed}");
        }
        // Short keys and unrelated names stay custom keys without a hint.
        for custom in [
            "max_jobs",
            "ssl",
            "rule",
            "note",
            "owner",
            "custom_tag",
            "jobs",
            "",
            "ключ",
            "max",
        ] {
            assert_eq!(misspelled(custom, HOST_KEYS), None, "{custom}");
        }
    }

    #[test]
    fn every_listed_catalog_key_is_a_field_and_a_custom_key_survives_with_a_hint() {
        let mut entry = serde_json::json!({"custom_tag": 1, "max_job": 4});
        for key in HOST_KEYS {
            entry[*key] = match *key {
                "primary" => true.into(),
                "allowed_projects" => serde_json::json!(["/tmp/fleet-project"]),
                "aliases" | "capabilities" | "protected_containers" | "protected_services" => {
                    serde_json::json!(["x"])
                }
                "max_jobs" | "overflow_priority" => 1.into(),
                "busy_cpu_pct" | "min_free_ram_gb" | "min_free_disk_gb" => 1.5.into(),
                "fleet_policy" => serde_json::json!({}),
                _ => "x".into(),
            };
        }
        let host: HostConfig = serde_json::from_value(entry).unwrap();
        let mut custom: Vec<_> = host.extra.keys().map(String::as_str).collect();
        custom.sort();
        assert_eq!(custom, ["custom_tag", "max_job"]);
        assert_eq!(host.misspelled_keys(), [("max_job", "max_jobs")]);
    }

    fn temp_config() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("hosts.json");
        (dir, path)
    }

    #[test]
    fn project_access_pins_physical_directories_and_round_trips_empty_rules() {
        use std::os::unix::fs::symlink;
        let (tmp, catalog) = temp_config();
        let root = tmp.path().canonicalize().unwrap();
        let allowed = root.join("app");
        let other = root.join("other/app");
        let link = root.join("shortcut");
        fs::create_dir_all(allowed.join("sub")).unwrap();
        fs::create_dir_all(&other).unwrap();
        symlink(&allowed, &link).unwrap();
        let rows = serde_json::json!([
            {"name":"free"},
            {"name":"closed", "allowed_projects":[]},
            {"name":"limited", "allowed_projects":[allowed, root.join("offline")], "custom":9}
        ]);
        fs::write(&catalog, rows.to_string()).unwrap();
        let hosts = load_host_configs_from(&catalog).unwrap();
        assert!(hosts[0].allows_project(&other));
        assert!(!hosts[1].allows_project(&allowed));
        let limited = &hosts[2];
        assert!(limited.allows_project(&link));
        assert!(limited.allows_project(&other.join("../../app")));
        assert!(!limited.allows_project(&other));
        assert!(!limited.allows_project(&allowed.join("sub")));
        assert!(!limited.allows_project(&root.join("offline")));
        fs::rename(&allowed, root.join("old")).unwrap();
        symlink(&other, &allowed).unwrap();
        assert!(!limited.allows_project(&link));
        assert!(!limited.allows_project(&allowed));
        save_host_configs_to(&catalog, &hosts).unwrap();
        let saved: serde_json::Value =
            serde_json::from_slice(&fs::read(&catalog).unwrap()).unwrap();
        assert!(saved[0].get("allowed_projects").is_none());
        assert_eq!(saved[1]["allowed_projects"], rows[1]["allowed_projects"]);
        assert_eq!(saved[2]["allowed_projects"], rows[2]["allowed_projects"]);
        assert_eq!(saved[2]["custom"], 9);
    }

    #[test]
    fn malformed_project_rules_never_grant_access() {
        for invalid in [
            "null",
            r#""foo""#,
            r#"["app"]"#,
            r#"["/a/../b"]"#,
            r#"["/"]"#,
        ] {
            let raw = format!(r#"{{"name":"host","allowed_projects":{invalid}}}"#);
            assert!(
                serde_json::from_str::<HostConfig>(&raw).is_err(),
                "{invalid}"
            );
        }
    }

    #[test]
    fn refuses_linked_catalog_and_staging_file_without_touching_target() {
        let (dir, path) = temp_config();
        let other = dir.path().join("other");
        fs::write(&other, "[]").unwrap();
        std::os::unix::fs::symlink(&other, &path).unwrap();
        assert!(load_host_configs_from(&path).is_err());
        assert!(save_host_configs_to(&path, &[HostConfig::default()]).is_err());
        fs::remove_file(&path).unwrap();
        let temp = dir
            .path()
            .join(format!(".hosts.json.tmp.{}", std::process::id()));
        std::os::unix::fs::symlink(&other, &temp).unwrap();
        assert!(save_host_configs_to(&path, &[HostConfig::default()]).is_err());
        assert_eq!(fs::read_to_string(other).unwrap(), "[]");
    }

    #[test]
    fn editing_a_group_preserves_other_labels_and_unrelated_fields() {
        let (_dir, path) = temp_config();
        let original =
            r#"[{"name":"w1","custom":3,"capabilities":["gpu","group:lab"]},{"name":"w2"}]"#;
        fs::write(&path, original).unwrap();
        for _ in 0..2 {
            let hosts = set_worker_group(&path, "w1", "home", true).unwrap();
            assert_eq!(hosts[0].capabilities, ["gpu", "group:lab", "group:home"]);
        }
        assert!(set_worker_group(&path, "w1", "", true).is_err());
        assert!(set_worker_group(&path, "missing", "office", true).is_err());
        set_worker_group(&path, "w1", "home", false).unwrap();
        let saved: serde_json::Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        assert_eq!(
            saved,
            serde_json::from_str::<serde_json::Value>(original).unwrap()
        );
    }

    #[test]
    fn add_and_remove_hosts_preserves_extra_fields_and_blocks_last_removal() {
        let (_dir, path) = temp_config();
        fs::write(
            &path,
            r#"[
  {
    "name": "homepc",
    "short_name": "PC",
    "primary": true,
    "ssh": "homepc",
    "os": "linux",
    "arch": "x86_64",
    "max_jobs": 5,
    "custom_tag": "keep-me"
  }
]"#,
        )
        .unwrap();

        let added = add_host_config_to(
            &path,
            HostConfig {
                name: "mac4".to_string(),
                ssh: "mac4".to_string(),
                os: "macos".to_string(),
                arch: "arm64".to_string(),
                docker: "colima".to_string(),
                ..Default::default()
            },
        )
        .expect("add mac4");
        assert_eq!(added.len(), 2);
        assert_eq!(added[1].short_name, "M4");
        assert_eq!(added[1].overflow_priority, 1);
        assert!(added[1].capabilities.contains(&"macos".to_string()));
        assert!(added[1].capabilities.contains(&"docker".to_string()));
        assert_eq!(
            added[0].extra.get("custom_tag").and_then(|v| v.as_str()),
            Some("keep-me")
        );

        // Duplicate name rejected (case-insensitive)
        assert!(
            add_host_config_to(
                &path,
                HostConfig {
                    name: "MAC4".to_string(),
                    ..Default::default()
                }
            )
            .is_err()
        );

        let after_remove = remove_host_config_from(&path, "mac4").expect("remove mac4");
        assert_eq!(after_remove.len(), 1);
        assert_eq!(after_remove[0].name, "homepc");
        assert_eq!(
            after_remove[0]
                .extra
                .get("custom_tag")
                .and_then(|v| v.as_str()),
            Some("keep-me")
        );

        // Last remaining host cannot be removed
        assert!(remove_host_config_from(&path, "homepc").is_err());
    }

    #[test]
    fn a_new_catalog_is_private_and_ranks_a_worker_after_the_others() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("new/hosts.json");
        let host = |name: &str| HostConfig {
            name: name.into(),
            ..Default::default()
        };
        add_host_config_to(&path, host("w1")).unwrap();
        let mode = |path: &Path| path.metadata().unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(path.parent().unwrap()), 0o700);
        // The monitor gives this worker the default rank, and the next one follows it.
        fs::write(&path, r#"[{"name":"w1"}]"#).unwrap();
        let hosts = add_host_config_to(&path, host("w2")).unwrap();
        let ranks: Vec<_> = hosts.iter().map(|h| h.overflow_priority).collect();
        assert_eq!(ranks, [5, 6]);
    }

    #[test]
    fn unrelated_catalog_edits_preserve_absent_fields() {
        let (_dir, path) = temp_config();
        let initial = serde_json::json!([{"name":"old", "custom":{"a":1}, "min_free_disk_gb":0}]);
        fs::write(&path, initial.to_string()).unwrap();
        add_host_config_to(
            &path,
            HostConfig {
                name: "new".into(),
                ..Default::default()
            },
        )
        .unwrap();
        remove_host_config_from(&path, "new").unwrap();
        let updated: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(initial, updated);
    }

    #[test]
    fn labels_keep_worker_names_and_never_become_ambiguous() {
        let (_dir, path) = temp_config();
        let initial = serde_json::json!([
            {"name":"mac1", "short_name":"M1", "aliases":["mini1"], "custom":1},
            {"name":"mac2", "short_name":"M2", "rex":"Mac mini 2"}
        ]);
        fs::write(&path, initial.to_string()).unwrap();
        let raw = || -> serde_json::Value {
            serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap()
        };

        let hosts = rename_host_config_to(&path, "mac1", "  Студия у окна ", "СТ").unwrap();
        assert_eq!(
            (hosts[0].name.as_str(), hosts[0].title()),
            ("mac1", "Студия у окна")
        );
        assert!(hosts[0].matches("студия У ОКНА") && hosts[0].matches("mini1"));
        assert_eq!(raw()[0]["short_name"], "СТ");
        assert_eq!(raw()[0]["custom"], 1);
        assert_eq!(raw()[1], initial[1]);

        // Every spelling that commands accept for another worker is taken.
        for taken in ["MAC1", "mini1", "студия у окна"] {
            let error = rename_host_config_to(&path, "mac2", taken, "M2").unwrap_err();
            assert!(error.to_string().contains("machine mac1"), "{error}");
        }
        for invalid in ["auto", "-x", "a\nb", &"x".repeat(65)] {
            assert!(rename_host_config_to(&path, "mac2", invalid, "M2").is_err());
        }
        assert!(rename_host_config_to(&path, "mac2", "ok", "too long").is_err());
        assert!(rename_host_config_to(&path, "missing", "ok", "OK").is_err());
        let duplicate = HostConfig {
            name: "studio".into(),
            display_name: "Студия у окна".into(),
            ..Default::default()
        };
        assert!(add_host_config_to(&path, duplicate).is_err());

        // The original name or an empty field removes the label.
        for reset in ["mac1", ""] {
            rename_host_config_to(&path, "mac1", "Temporary", "M1").unwrap();
            rename_host_config_to(&path, "mac1", reset, "").unwrap();
            assert_eq!(raw(), initial);
        }
    }

    #[test]
    fn a_new_worker_never_shares_a_name_with_another_one() {
        let (_dir, path) = temp_config();
        let initial = serde_json::json!([
            {"name":"mac1", "ssh":"mac1.local", "rex":"Studio", "aliases":["mini1"]}
        ]);
        fs::write(&path, initial.to_string()).unwrap();
        let worker = |name: &str, ssh: &str, rex: &str| HostConfig {
            name: name.into(),
            ssh: ssh.into(),
            rex: rex.into(),
            ..Default::default()
        };
        for (name, ssh, rex) in [
            ("mini1", "new.local", ""),
            ("MAC1.local", "new.local", ""),
            ("studio", "new.local", ""),
            // The new worker would also answer to the name of the old one.
            ("mac2", "mac1", ""),
            ("mac2", "new.local", "Mac1"),
        ] {
            let error = add_host_config_to(&path, worker(name, ssh, rex)).unwrap_err();
            assert!(error.to_string().contains("machine mac1"), "{error}");
        }
        let kept: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(kept, initial);
        // Two workers may share a connection while their names differ.
        add_host_config_to(&path, worker("mac2", "mac1.local", "")).unwrap();
    }

    #[test]
    fn reordering_moves_whole_entries_and_keeps_unknown_ones() {
        let (_dir, path) = temp_config();
        let row = |name: &str| serde_json::json!({"name":name, "custom":name});
        let write = |names: &[&str]| {
            let rows: Vec<_> = names.iter().map(|n| row(n)).collect();
            fs::write(&path, serde_json::json!(rows).to_string()).unwrap();
        };
        let order = |names: &[&str]| -> Vec<String> {
            let names: Vec<_> = names.iter().map(|n| n.to_string()).collect();
            reorder_host_configs_to(&path, &names).unwrap();
            let rows: Vec<serde_json::Value> =
                serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
            rows.iter()
                .map(|r| {
                    assert_eq!(r, &row(r["name"].as_str().unwrap()));
                    r["name"].as_str().unwrap().to_owned()
                })
                .collect()
        };
        write(&["a", "b", "c"]);
        assert_eq!(order(&["c", "a", "b"]), ["c", "a", "b"]);
        // Another client added `d` and removed `b` after the app had read the catalog.
        write(&["a", "d", "c"]);
        assert_eq!(order(&["c", "b", "a"]), ["c", "d", "a"]);
        let before = fs::read_to_string(&path).unwrap();
        order(&["c", "d", "a"]);
        assert_eq!(fs::read_to_string(&path).unwrap(), before);
    }

    #[test]
    fn derives_compact_short_names() {
        assert_eq!(derive_short_name("mac4"), "M4");
        assert_eq!(derive_short_name("worker-12"), "W12");
        assert_eq!(derive_short_name("gpu-box"), "GPU");
        assert_eq!(derive_short_name("homepc"), "HOM");
        assert_eq!(derive_short_name("a123"), "A12");
        assert_eq!(derive_short_name("12"), "12");
        assert_eq!(derive_short_name(""), "HST");
    }

    #[test]
    fn parses_ssh_config_aliases_without_wildcards() {
        let cfg = r#"
# Comment
Host *
  ServerAliveInterval 15

Host homepc mac1 !blocked-host *.internal
  ControlMaster auto

Host gpu-box
  HostName 10.0.0.5
"#;
        assert_eq!(
            parse_ssh_config_aliases(cfg),
            vec!["homepc", "mac1", "gpu-box"]
        );
        let included = directive(
            "include a ~/b # c\n#Include d\nHost e\n\tInclude f",
            "Include",
        );
        assert_eq!(included.collect::<Vec<_>>(), ["a", "~/b", "f"]);
    }

    #[test]
    fn parses_macos_and_linux_probe_outputs() {
        let mac = parse_new_host_probe(
            "OS=Darwin\nARCH=arm64\nCORES=10\nMEM_BYTES=17179869184\nCPU=Apple M4\nDOCKER=colima\nRSYNC=1\n",
        )
        .expect("parse mac");
        assert_eq!(mac.os, "macos");
        assert_eq!(mac.arch, "arm64");
        assert_eq!(mac.cores, 10);
        assert_eq!(mac.cpu_model, "M4");
        assert!((mac.ram_total_gb - 16.0).abs() < 0.1);
        assert_eq!(mac.docker, "colima");
        assert!(mac.has_rsync);
        assert!(mac.capabilities.contains(&"fast-single-core".to_string()));

        let linux = parse_new_host_probe(
            "OS=Linux\nARCH=x86_64\nCORES=16\nMEM_BYTES=51539607552\nCPU=Intel(R) Core(TM) i9-9900 CPU @ 3.10GHz\nDOCKER=native\nRSYNC=1\n",
        )
        .expect("parse linux");
        assert_eq!(linux.os, "linux");
        assert_eq!(linux.cpu_model, "i9-9900");
        assert!(linux.capabilities.contains(&"heavy-ram".to_string()));
        assert_eq!(linux.suggested_max_jobs, 5);

        let error = parse_new_host_probe("OS=Linux\nRSYNC=1\nMISSING=Bash\n").unwrap_err();
        assert!(error.to_string().contains("has no Bash"), "{error}");
        assert!(parse_new_host_probe("OS=Linux\nRSYNC=1\nMISSING=\n").is_ok());
    }

    #[test]
    fn rejects_invalid_host_names_and_ssh_targets() {
        assert!(validate_host_name("-bad").is_err());
        assert!(validate_host_name("bad name").is_err());
        assert!(validate_host_name("ok_host-1.local").is_ok());
        assert!(validate_ssh_target("-oProxyCommand=bad").is_err());
        assert!(validate_ssh_target("user@host.local").is_ok());
        assert!(validate_ssh_target("Mac mini 1").is_err());
        assert!(valid_rex_alias("Mac mini 1"));
        for invalid in ["", "  ", "-S", "  -s", "mac\nmini", "mac\0"] {
            assert!(!valid_rex_alias(invalid));
        }
    }

    #[test]
    fn generated_host_round_trips_through_the_worker_catalog() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("missing/hosts.json");
        add_host_config_to(
            &path,
            HostConfig {
                name: "gpu-box".to_string(),
                ssh: "gpu-box".to_string(),
                os: "linux".to_string(),
                arch: "x86_64".to_string(),
                docker: "native".to_string(),
                primary: true,
                max_jobs: 4,
                ..Default::default()
            },
        )
        .expect("write hosts.json");

        let hosts = load_host_configs_from(&path).unwrap();
        assert_eq!(hosts.len(), 1);
        assert_eq!(hosts[0].name, "gpu-box");
        assert_eq!(hosts[0].short_name, "GPU");
    }
}
