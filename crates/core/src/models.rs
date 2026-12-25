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

    pub fn short_badge(&self) -> &'static str {
        match self {
            HostState::Idle => "IDLE",
            HostState::Light => "LIGHT",
            HostState::Busy => "BUSY",
            HostState::Exclusive => "EXCL",
            HostState::Offline => "OFF",
        }
    }

    pub fn full_badge(&self) -> &'static str {
        match self {
            HostState::Idle => "IDLE",
            HostState::Light => "LIGHT",
            HostState::Busy => "BUSY",
            HostState::Exclusive => "EXCLUSIVE",
            HostState::Offline => "OFFLINE",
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

    pub fn label(self) -> &'static str {
        match self {
            ThemePreference::System => "Auto",
            ThemePreference::Light => "Light",
            ThemePreference::Dark => "Dark",
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FleetStatusResponse {
    #[serde(default)]
    pub ok: bool,
    #[serde(default)]
    pub timestamp: i64,
    #[serde(default)]
    pub hosts: Vec<HostStatus>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HostStatus {
    #[serde(default)]
    pub name: String,
    /// A label for people. Commands and stored keys use `name`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub display_name: String,
    #[serde(default)]
    pub short_name: String,
    #[serde(default)]
    pub primary: bool,
    #[serde(default = "default_priority")]
    pub overflow_priority: u32,
    #[serde(default)]
    pub ssh: String,
    #[serde(default)]
    pub rex: Option<String>,
    #[serde(default)]
    pub os: String,
    #[serde(default)]
    pub arch: String,
    #[serde(default)]
    pub cpu_model: String,
    #[serde(default)]
    pub docker_mode: String,
    #[serde(default)]
    pub capabilities: Vec<String>,
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub reachable: bool,
    #[serde(default)]
    pub transport: String,
    #[serde(default)]
    pub probe_ms: u64,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub cores: u32,
    #[serde(default)]
    pub cpu_pct: Option<f64>,
    #[serde(default)]
    pub load: Vec<f64>,
    #[serde(default)]
    pub ram_used_gb: f64,
    #[serde(default)]
    pub ram_total_gb: f64,
    #[serde(default)]
    pub ram_avail_gb: f64,
    #[serde(default)]
    pub disk_free_gb: f64,
    #[serde(default)]
    pub disk_total_gb: f64,
    #[serde(default)]
    pub disk_used_pct: u32,
    #[serde(default)]
    pub max_jobs: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub admission_blocked: Option<String>,
    #[serde(default = "default_disk_limit")]
    pub min_free_disk_gb: f64,
    #[serde(default)]
    pub exclusive_lock: Option<serde_json::Value>,
    #[serde(default)]
    pub jobs: Vec<FleetJob>,
    /// A slot is already occupied while the worker starts the job.
    #[serde(default)]
    pub starting_jobs: u32,
    #[serde(default)]
    pub affinity: bool,
    /// The worker already holds every profile image of the job being placed.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub images_ready: bool,
    /// Recently finished jobs; filled when status is requested with `--history N`.
    #[serde(default)]
    pub history: Vec<HistoryJob>,
    #[serde(default)]
    pub containers: Vec<DockerContainer>,
    #[serde(default)]
    pub stale_containers: Vec<DockerContainer>,
    #[serde(default)]
    pub active_procs: Vec<ActiveProc>,
    #[serde(default)]
    pub rex_blocks: Vec<RexBlock>,
    #[serde(default)]
    pub state: HostState,
}

fn default_priority() -> u32 {
    5
}
fn default_disk_limit() -> f64 {
    15.0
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

    pub fn top_proc_cpu(&self) -> f64 {
        self.active_procs
            .iter()
            .map(|p| p.pcpu)
            .fold(0.0_f64, f64::max)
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

    /// Peak single-core usage among active workload processes (rounded %).
    pub fn peak_core_pct(&self) -> u32 {
        if !self.reachable {
            return 0;
        }
        self.top_proc_cpu().round().max(0.0) as u32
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

    pub fn idle_subtitle(&self) -> String {
        if !self.reachable {
            return self
                .error
                .clone()
                .unwrap_or_else(|| "Недоступен".to_string());
        }
        let docker_label = match self.docker_mode.as_str() {
            "native" => "Native Docker",
            "docker-desktop" => "Docker Desktop",
            "colima (4c/6G)" => "Colima 4c/6G",
            other if !other.is_empty() => other,
            _ => "Docker",
        };
        format!("Свободен · {docker_label}")
    }

    pub fn metadata_line(&self) -> String {
        let os_label = if self.os.eq_ignore_ascii_case("linux") {
            "Ubuntu"
        } else if self.os.eq_ignore_ascii_case("macos") {
            "macOS"
        } else {
            self.os.as_str()
        };
        let docker_label = match self.docker_mode.as_str() {
            "native" => "Native Docker",
            "docker-desktop" => "Docker Desktop",
            "colima (4c/6G)" => "Colima 4c/6G",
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
pub struct FleetJob {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub project: String,
    #[serde(default)]
    pub branch: String,
    #[serde(default)]
    pub caller: String,
    /// Agent conversation that launched the job (empty for a plain terminal).
    #[serde(default)]
    pub session: String,
    #[serde(default)]
    pub worktree: String,
    #[serde(default)]
    pub cwd: String,
    #[serde(default)]
    pub cmd: String,
    #[serde(default)]
    pub exclusive: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub locks: Vec<String>,
    #[serde(default)]
    pub bg: bool,
    #[serde(default)]
    pub pid: Option<u32>,
    #[serde(default)]
    pub started_at: Option<i64>,
    #[serde(default)]
    pub log: Option<String>,
    #[serde(default)]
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
pub struct DockerContainer {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub running_for: String,
    #[serde(default)]
    pub image: String,
    #[serde(default)]
    pub protected: bool,
    #[serde(default)]
    pub stale: bool,
    #[serde(default)]
    pub age_hours: f64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ActiveProc {
    #[serde(default)]
    pub pid: u32,
    #[serde(default)]
    pub pcpu: f64,
    #[serde(default)]
    pub pmem: f64,
    #[serde(default)]
    pub etime: String,
    #[serde(default)]
    pub comm: String,
    #[serde(default)]
    pub args: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RexBlock {
    #[serde(default)]
    pub session: String,
    #[serde(default)]
    pub window: String,
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub label: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct JobsResponse {
    #[serde(default)]
    pub ok: bool,
    #[serde(default)]
    pub hosts: Vec<HostJobsRow>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HostJobsRow {
    #[serde(default)]
    pub host: String,
    #[serde(default)]
    pub reachable: bool,
    #[serde(default)]
    pub jobs: Vec<FleetJob>,
    #[serde(default)]
    pub history: Vec<HistoryJob>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HistoryJob {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub setup_s: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failed_stage: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_s: Option<u64>,
    #[serde(default)]
    pub host: String,
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub project: String,
    #[serde(default)]
    pub branch: String,
    #[serde(default)]
    pub caller: String,
    #[serde(default)]
    pub session: String,
    #[serde(default)]
    pub worktree: String,
    #[serde(default)]
    pub cmd: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exclusive: Option<bool>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub locks: Vec<String>,
    #[serde(default)]
    pub started_at: i64,
    #[serde(default)]
    pub finished_at: i64,
    #[serde(default)]
    pub duration_s: u64,
    #[serde(default)]
    pub exit_code: i32,
    #[serde(default)]
    pub log: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CleanAuditResponse {
    #[serde(default)]
    pub ok: bool,
    #[serde(default)]
    pub stale_containers: Vec<StaleContainerFinding>,
    #[serde(default)]
    pub disk_warnings: Vec<DiskWarningFinding>,
    #[serde(default)]
    pub mutagen_issues: Vec<MutagenIssue>,
}

impl CleanAuditResponse {
    pub fn total_issues(&self) -> usize {
        self.stale_containers.len() + self.mutagen_issues.len()
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct StaleContainerFinding {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub id: String,
    #[serde(default)]
    pub host: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub age_hours: f64,
    #[serde(default)]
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
pub struct MutagenIssue {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub conflicts: u32,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub connected: bool,
}
