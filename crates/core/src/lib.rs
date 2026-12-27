pub mod cli;
pub mod format;
pub mod hosts_config;
pub mod l10n;
pub mod models;
pub mod monitor;
pub mod policy;
pub mod settings;
pub mod workers;

pub use cli::{FleetClient, RunTaskRequest, RunTaskResponse, StatusSnapshot, take_utf8_prefix};
pub use format::{
    compact_cmd, format_duration, format_duration_compact, format_gb_short,
    format_menu_bar_summary, pick_auto_host_preview, pick_auto_host_preview_for,
};
pub use hosts_config::{
    HostConfig, HostProbeInfo, add_host_config, add_host_config_to, default_capabilities,
    derive_short_name, hosts_config_path, list_available_ssh_aliases, load_host_configs,
    load_host_configs_from, remove_host_config, remove_host_config_from, rename_host_config_to,
    reorder_host_configs_to, save_host_configs_to,
};
pub use l10n::{L10n, Language};
pub use models::*;
mod next;
pub use next::initialize_next;
