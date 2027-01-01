use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HostState {
    Idle,
    Light,
    Busy,
    Exclusive,
    #[default]
    Offline,
}

impl HostState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Light => "light",
            Self::Busy => "busy",
            Self::Exclusive => "exclusive",
            Self::Offline => "offline",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThemePreference {
    System,
    Light,
    Dark,
}

impl ThemePreference {
    pub fn cycle(self) -> Self {
        match self {
            ThemePreference::System => ThemePreference::Light,
            ThemePreference::Light => ThemePreference::Dark,
            ThemePreference::Dark => ThemePreference::System,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct HostStatus {
    pub name: String,
    /// A label for people. Commands and stored keys use `name`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub display_name: String,
    pub short_name: String,
    pub primary: bool,
    pub overflow_priority: u32,
    pub ssh: String,
    pub rex: Option<String>,
    pub os: String,
    pub arch: String,
    pub cpu_model: String,
    pub docker_mode: String,
    pub capabilities: Vec<String>,
    pub role: String,
    pub reachable: bool,
    pub transport: String,
    pub probe_ms: u64,
    pub error: Option<String>,
    /// The daemon reported a failed attempt instead of a new one. Its age in seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_try_s: Option<u64>,
    pub cores: u32,
    pub cpu_pct: Option<f64>,
    pub load: Vec<f64>,
    pub ram_used_gb: f64,
    pub ram_total_gb: f64,
    pub ram_avail_gb: f64,
    pub disk_free_gb: f64,
    pub disk_total_gb: f64,
    pub disk_used_pct: u32,
    pub max_jobs: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub admission_blocked: Option<String>,
    pub min_free_disk_gb: f64,
    pub exclusive_lock: Option<serde_json::Value>,
    pub jobs: Vec<FleetJob>,
    /// A slot is already occupied while the worker starts the job.
    pub starting_jobs: u32,
    pub affinity: bool,
    /// The worker already holds every profile image of the job being placed.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub images_ready: bool,
    /// Recently finished jobs; filled when status is requested with `--history N`.
    pub history: Vec<HistoryJob>,
    pub containers: Vec<DockerContainer>,
    pub stale_containers: Vec<DockerContainer>,
    pub active_procs: Vec<ActiveProc>,
    pub rex_blocks: Vec<RexBlock>,
    pub state: HostState,
}

impl HostStatus {
    /// The label chosen by the operator, or the worker name.
    pub fn title(&self) -> &str {
        crate::hosts_config::display_title(&self.display_name, &self.name)
    }

    /// Only a whole-worker reservation prevents unrelated jobs from sharing slots.
    pub fn reserved(&self) -> bool {
        self.state == HostState::Exclusive
            || self.exclusive_lock.is_some()
            || self.jobs.iter().any(|job| job.exclusive)
    }

    pub fn occupied_slots(&self) -> usize {
        self.jobs.len() + self.starting_jobs as usize
    }

    pub fn is_linux_tower(&self) -> bool {
        self.os.eq_ignore_ascii_case("linux")
    }

    pub fn load1(&self) -> f64 {
        self.load.first().copied().unwrap_or(0.0)
    }

    pub fn sum_proc_cpu(&self) -> f64 {
        self.active_procs.iter().map(|p| p.pcpu).sum()
    }

    /// Displayed CPU percentage across ALL cores/threads of the machine (0..=100%).
    /// Uses `cpu_pct` measured by `fleet` (`sum(pcpu) / cores`), with a fallback
    /// combining `load1 / cores` and active workload procs if older JSON is parsed.
    pub fn display_cpu_pct(&self) -> u32 {
        if !self.reachable {
            return 0;
        }
        if let Some(pct) = self.cpu_pct {
            return pct.round().clamp(0.0, 100.0) as u32;
        }
        let cores = self.cores.max(1) as f64;
        let by_load = (self.load1() / cores) * 100.0;
        let by_procs = self.sum_proc_cpu() / cores;
        by_load.max(by_procs).round().clamp(0.0, 100.0) as u32
    }

    pub fn ram_used_pct(&self) -> f32 {
        if self.ram_total_gb <= 0.0 {
            return 0.0;
        }
        ((self.ram_used_gb / self.ram_total_gb) * 100.0).clamp(0.0, 100.0) as f32
    }

    /// Partition capacity in GB (from `disk_total_gb`, or inferred from free + used%).
    pub fn effective_disk_total_gb(&self) -> f64 {
        if self.disk_total_gb > 0.1 {
            return self.disk_total_gb;
        }
        let free_pct = (100u32.saturating_sub(self.disk_used_pct)).max(1) as f64 / 100.0;
        (self.disk_free_gb / free_pct).round()
    }

    pub fn is_disk_tight(&self) -> bool {
        self.reachable && (self.disk_used_pct >= 65 || self.disk_free_gb < 35.0)
    }

    pub fn effective_max_jobs(&self) -> u32 {
        if self.max_jobs > 0 { self.max_jobs } else { 2 }
    }

    pub fn effective_min_free_disk_gb(&self) -> f64 {
        // Zero is a valid explicit setting. Absent limits default during deserialization.
        self.min_free_disk_gb
    }

    pub fn slots_label(&self) -> String {
        if !self.reachable {
            "—".to_string()
        } else if self.reserved() {
            "LOCK".to_string()
        } else {
            format!("{}/{}", self.occupied_slots(), self.effective_max_jobs())
        }
    }

    pub fn metadata_line(&self) -> String {
        let os_label = if self.os.eq_ignore_ascii_case("linux") {
            "Linux"
        } else if self.os.eq_ignore_ascii_case("macos") {
            "macOS"
        } else {
            self.os.as_str()
        };
        let docker_label = match self.docker_mode.as_str() {
            "native" => "Native Docker",
            "docker-desktop" => "Docker Desktop",
            other => other,
        };
        let core_unit = if self.os.eq_ignore_ascii_case("linux") {
            format!("{}t", self.cores)
        } else {
            format!("{}c", self.cores)
        };
        let mut parts = vec![
            format!("{os_label} {}", self.arch),
            format!("{} ({core_unit})", self.cpu_model),
        ];
        if !docker_label.is_empty() {
            parts.push(docker_label.to_string());
        }
        if self.capabilities.iter().any(|c| c == "vpn") {
            parts.push("VPN".to_string());
        }
        parts.join(" · ")
    }

    pub fn temp_containers(&self) -> Vec<&DockerContainer> {
        self.containers
            .iter()
            .filter(|c| !c.protected && !c.stale)
            .collect()
    }

    pub fn protected_containers(&self) -> Vec<&DockerContainer> {
        self.containers.iter().filter(|c| c.protected).collect()
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct FleetJob {
    pub id: String,
    pub label: String,
    pub project: String,
    pub branch: String,
    pub caller: String,
    /// Agent conversation that launched the job (empty for a plain terminal).
    pub session: String,
    pub worktree: String,
    pub cwd: String,
    /// Stable across isolated copies of the same source and working directory.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub isolated_cwd_key: Option<String>,
    pub cmd: String,
    pub exclusive: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub locks: Vec<String>,
    pub bg: bool,
    pub pid: Option<u32>,
    pub started_at: Option<i64>,
    pub log: Option<String>,
    pub elapsed_s: u64,
}

impl FleetJob {
    pub fn origin(&self) -> &str {
        match self.caller.trim() {
            "codex" => "Codex",
            "claude" => "Claude",
            "cursor" => "Cursor",
            "gemini" => "Gemini",
            "opencode" => "OpenCode",
            "agy" => "Antigravity",
            "pi" => "Pi",
            "omp" => "Oh My Pi",
            "" | "user" | "fleet-next" | "fleet" => "",
            name => name,
        }
    }

    /// Keep the full identifier for grouping. Only abbreviate it for presentation.
    pub fn session_tag(&self) -> String {
        let text = self.session.trim();
        if text.is_empty() {
            return String::new();
        }
        let mut tail = text.chars().rev().take(6).collect::<Vec<_>>();
        tail.reverse();
        format!(" · #{}", tail.into_iter().collect::<String>())
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct DockerContainer {
    pub id: String,
    pub name: String,
    pub status: String,
    pub running_for: String,
    pub image: String,
    pub protected: bool,
    pub stale: bool,
    pub age_hours: f64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ActiveProc {
    pub pid: u32,
    pub pcpu: f64,
    pub pmem: f64,
    pub etime: String,
    pub comm: String,
    pub args: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct RexBlock {
    pub session: String,
    pub window: String,
    pub id: String,
    pub label: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct HistoryJob {
    /// Optional worker metadata for local comparisons. Keep the typed JSON
    /// output compatible with clients that predate these fields.
    #[serde(default, skip_serializing)]
    pub cpus: Option<u64>,
    #[serde(default, skip_serializing)]
    pub comparison_settings: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stopped: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timed_out: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact_error: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capture_changes: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub setup_s: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failed_stage: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_s: Option<u64>,
    pub host: String,
    pub id: String,
    pub label: String,
    pub project: String,
    pub branch: String,
    pub caller: String,
    pub session: String,
    pub worktree: String,
    /// Missing in older history rows. An explicit empty string means the worker's home.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub isolated_cwd_key: Option<String>,
    pub cmd: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exclusive: Option<bool>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub locks: Vec<String>,
    pub started_at: i64,
    pub finished_at: i64,
    pub duration_s: u64,
    pub exit_code: i32,
    pub log: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct CleanAuditResponse {
    pub ok: bool,
    pub stale_containers: Vec<StaleContainerFinding>,
    pub disk_warnings: Vec<DiskWarningFinding>,
    pub mutagen_issues: Vec<MutagenIssue>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct StaleContainerFinding {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub id: String,
    pub host: String,
    pub name: String,
    pub status: String,
    pub age_hours: f64,
    pub suggested_cmd: String,
}

impl StaleContainerFinding {
    pub fn key(&self) -> String {
        format!("{}:{}", self.host, self.id)
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DiskWarningFinding {
    #[serde(default)]
    pub host: String,
    #[serde(default)]
    pub disk_free_gb: f64,
    #[serde(default)]
    pub disk_used_pct: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MutagenIssue {
    pub name: String,
    pub conflicts: u32,
    pub status: String,
    pub connected: bool,
}
