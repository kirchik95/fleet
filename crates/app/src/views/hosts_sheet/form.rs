use crate::controller::FleetController;
use fleet_core::{HostConfig, HostProbeInfo, default_capabilities, derive_short_name};
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::*;

pub struct AddHostFormState {
    pub ssh_input: Entity<InputState>,
    pub name_input: Entity<InputState>,
    pub short_name_input: Entity<InputState>,
    pub caps_input: Entity<InputState>,
    pub role_input: Entity<InputState>,
    pub rex_input: Entity<InputState>,
    pub os: String,
    pub arch: String,
    pub docker: String,
    pub cpu_model: String,
    pub ram_total_gb: f64,
    pub max_jobs: u32,
    pub primary: bool,
    pub advanced: bool,
    pub caps_manually_edited: bool,
    /// The fields hold what a probe found on the machine in `ssh_input`.
    probed: bool,
}

impl AddHostFormState {
    pub fn new(window: &mut Window, cx: &mut App) -> Self {
        let ssh_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("gpu-box / user@192.168.1.50"));
        let name_input = cx.new(|cx| InputState::new(window, cx).placeholder("gpu-box"));
        let short_name_input = cx.new(|cx| InputState::new(window, cx).placeholder("GPU"));
        let caps_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("linux, x86_64, docker")
                .default_value("linux, x86_64")
        });
        let role_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Heavy builds / tests"));
        let rex_input = cx.new(|cx| InputState::new(window, cx).placeholder("Mac mini 4"));

        Self {
            ssh_input,
            name_input,
            short_name_input,
            caps_input,
            role_input,
            rex_input,
            os: "linux".to_string(),
            arch: "x86_64".to_string(),
            docker: String::new(),
            cpu_model: String::new(),
            ram_total_gb: 0.0,
            max_jobs: 4,
            primary: false,
            advanced: false,
            caps_manually_edited: false,
            probed: false,
        }
    }

    fn reset_machine(&mut self, window: &mut Window, cx: &mut App) {
        self.os = "linux".to_string();
        self.arch = "x86_64".to_string();
        self.docker.clear();
        self.max_jobs = 4;
        self.caps_manually_edited = false;
        self.forget_hardware();
        self.caps_input
            .update(cx, |state, cx| state.set_value("linux, x86_64", window, cx));
    }

    /// The form does not show these values, so nobody can correct them for another machine.
    pub fn forget_hardware(&mut self) {
        self.cpu_model.clear();
        self.ram_total_gb = 0.0;
        self.probed = false;
    }

    pub fn reset(&mut self, window: &mut Window, cx: &mut App) {
        self.reset_machine(window, cx);
        self.primary = false;
        self.advanced = false;

        for input in [
            &self.ssh_input,
            &self.name_input,
            &self.short_name_input,
            &self.role_input,
            &self.rex_input,
        ] {
            input.update(cx, |state, cx| state.set_value("", window, cx));
        }
    }

    pub fn select_ssh_alias(&mut self, alias: &str, window: &mut Window, cx: &mut App) {
        if self.probed && self.ssh_input.read(cx).value().trim() != alias {
            self.reset_machine(window, cx);
        }
        let name = derive_name_from_ssh(alias);
        let short = derive_short_name(&name);
        self.ssh_input.update(cx, |state, cx| {
            state.set_value(alias.to_string(), window, cx)
        });
        self.name_input
            .update(cx, |state, cx| state.set_value(name, window, cx));
        self.short_name_input
            .update(cx, |state, cx| state.set_value(short, window, cx));
    }

    pub fn apply_probe(&mut self, info: &HostProbeInfo, window: &mut Window, cx: &mut App) {
        self.os = info.os.clone();
        self.arch = info.arch.clone();
        self.docker = info.docker.clone();
        self.cpu_model = info.cpu_model.clone();
        self.ram_total_gb = info.ram_total_gb;
        self.max_jobs = info.suggested_max_jobs;
        self.caps_manually_edited = false;
        self.probed = true;

        let caps_text = info.capabilities.join(", ");
        self.caps_input
            .update(cx, |state, cx| state.set_value(caps_text, window, cx));

        let current_name = self.name_input.read(cx).value().trim().to_string();
        if current_name.is_empty() {
            let ssh = self.ssh_input.read(cx).value().trim().to_string();
            if !ssh.is_empty() {
                let derived = derive_name_from_ssh(&ssh);
                let short = derive_short_name(&derived);
                self.name_input
                    .update(cx, |state, cx| state.set_value(derived, window, cx));
                if self.short_name_input.read(cx).value().trim().is_empty() {
                    self.short_name_input
                        .update(cx, |state, cx| state.set_value(short, window, cx));
                }
            }
        }
    }

    pub fn sync_default_caps(&mut self, window: &mut Window, cx: &mut App) {
        if self.caps_manually_edited {
            return;
        }
        let caps = default_capabilities(&self.os, &self.arch, &self.docker, self.ram_total_gb);
        self.caps_input
            .update(cx, |state, cx| state.set_value(caps.join(", "), window, cx));
    }

    pub fn build_config(&self, cx: &App) -> HostConfig {
        let ssh = self.ssh_input.read(cx).value().trim().to_string();
        let raw_name = self.name_input.read(cx).value().trim().to_string();
        let name = if raw_name.is_empty() && !ssh.is_empty() {
            derive_name_from_ssh(&ssh)
        } else {
            raw_name
        };
        let short_name = self.short_name_input.read(cx).value().trim().to_string();
        let caps: Vec<String> = self
            .caps_input
            .read(cx)
            .value()
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        let role = self.role_input.read(cx).value().trim().to_string();
        let rex = self.rex_input.read(cx).value().trim().to_string();
        let is_linux = self.os == "linux";

        HostConfig {
            name,
            display_name: String::new(),
            short_name,
            primary: self.primary,
            aliases: Vec::new(),
            ssh,
            rex,
            os: self.os.clone(),
            arch: self.arch.clone(),
            cpu_model: self.cpu_model.clone(),
            docker: self.docker.clone(),
            role,
            capabilities: caps,
            protected_containers: Vec::new(),
            protected_services: Vec::new(),
            max_jobs: self.max_jobs.max(1),
            fleet_policy: Default::default(),
            busy_cpu_pct: if is_linux { 700.0 } else { 400.0 },
            min_free_ram_gb: if is_linux { 4.0 } else { 2.5 },
            min_free_disk_gb: 15.0,
            overflow_priority: 0,
            extra: serde_json::Map::new(),
        }
    }
}

pub struct RenameFormState {
    pub label_input: Entity<InputState>,
    pub code_input: Entity<InputState>,
}

impl RenameFormState {
    pub fn new(window: &mut Window, cx: &mut App) -> Self {
        Self {
            label_input: cx.new(|cx| InputState::new(window, cx).placeholder("Mac mini 4")),
            code_input: cx.new(|cx| InputState::new(window, cx).placeholder("M4")),
        }
    }

    pub fn fill(&self, label: &str, code: &str, window: &mut Window, cx: &mut App) {
        for (input, value) in [(&self.label_input, label), (&self.code_input, code)] {
            input.update(cx, |state, cx| {
                state.set_value(value.to_owned(), window, cx)
            });
        }
        let focus = self.label_input.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
    }

    pub fn values(&self, cx: &App) -> (String, String) {
        (
            self.label_input.read(cx).value().to_string(),
            self.code_input.read(cx).value().to_string(),
        )
    }
}

pub fn subscribe_rename_inputs<V: 'static>(
    form: &RenameFormState,
    window: &mut Window,
    cx: &mut Context<V>,
    on_submit: fn(&mut V, &mut Window, &mut Context<V>),
) -> Vec<Subscription> {
    [&form.label_input, &form.code_input]
        .into_iter()
        .map(|input| {
            cx.subscribe_in(
                input,
                window,
                move |this, _, event: &InputEvent, window, cx| match event {
                    InputEvent::Change => cx.notify(),
                    InputEvent::PressEnter { .. } => on_submit(this, window, cx),
                    _ => {}
                },
            )
        })
        .collect()
}

fn derive_name_from_ssh(ssh: &str) -> String {
    let trimmed = ssh.trim();
    let host_part = trimmed.rsplit('@').next().unwrap_or(trimmed);
    let host_only = host_part.split(':').next().unwrap_or(host_part);
    host_only
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '-'
            }
        })
        .collect::<String>()
        .trim_matches('-')
        .to_string()
}

pub fn subscribe_add_host_inputs<V: 'static>(
    form: &AddHostFormState,
    window: &mut Window,
    cx: &mut Context<V>,
    controller: &Entity<FleetController>,
    on_ssh_edit: fn(&mut V, &mut Context<V>),
    on_caps_edit: fn(&mut V, &mut Context<V>),
    on_submit: fn(&mut V, &mut Window, &mut Context<V>),
) -> Vec<Subscription> {
    let mut subs = Vec::new();
    let probe_owner = controller.clone();
    subs.push(cx.subscribe_in(
        &form.ssh_input,
        window,
        move |this, _, event: &InputEvent, window, cx| match event {
            InputEvent::Change => {
                probe_owner.update(cx, |c, cx| c.clear_host_probe(cx));
                on_ssh_edit(this, cx);
            }
            InputEvent::PressEnter { .. } => on_submit(this, window, cx),
            _ => {}
        },
    ));
    for input in [
        &form.name_input,
        &form.short_name_input,
        &form.role_input,
        &form.rex_input,
    ] {
        subs.push(cx.subscribe_in(
            input,
            window,
            move |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => cx.notify(),
                InputEvent::PressEnter { .. } => on_submit(this, window, cx),
                _ => {}
            },
        ));
    }
    subs.push(cx.subscribe_in(
        &form.caps_input,
        window,
        move |this, _, event: &InputEvent, window, cx| match event {
            InputEvent::Change => on_caps_edit(this, cx),
            InputEvent::PressEnter { .. } => on_submit(this, window, cx),
            _ => {}
        },
    ));
    subs
}
