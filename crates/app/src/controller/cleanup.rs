use super::{ActiveModal, FleetController};
use fleet_core::{
    CleanAuditResponse, DiskWarningFinding, HostStatus, L10n, Language, MutagenIssue,
    StaleContainerFinding,
};
use gpui_kit::Context;
use std::collections::{BTreeMap, HashSet};
use std::time::Duration;

#[derive(Default)]
pub(crate) struct CleanupState {
    pub(crate) audit: CleanAuditResponse,
    pub(crate) selected: HashSet<String>,
    pub(crate) confirm_delete: bool,
    pub(crate) loading: bool,
    pub(crate) deleting: bool,
    pub(super) mutagen_generation: u64,
    pub(crate) mutagen_inspect_text: Option<(String, String)>,
}

impl CleanupState {
    fn apply_mutagen_issues(&mut self, ok: bool, issues: Option<Vec<MutagenIssue>>) -> bool {
        let mut changed = self.audit.ok != ok;
        self.audit.ok = ok;
        if let Some(issues) = issues
            && self.audit.mutagen_issues != issues
        {
            self.audit.mutagen_issues = issues;
            changed = true;
        }
        changed
    }
}

type Targets = BTreeMap<String, Vec<String>>;

fn stale_findings(hosts: &[HostStatus]) -> Vec<StaleContainerFinding> {
    hosts
        .iter()
        .filter(|h| h.reachable)
        .flat_map(|host| {
            host.containers
                .iter()
                .filter(|item| item.stale && !item.protected && !item.id.is_empty())
                .map(move |item| StaleContainerFinding {
                    host: host.name.clone(),
                    id: item.id.clone(),
                    name: item.name.clone(),
                    status: item.status.clone(),
                    age_hours: item.age_hours,
                    ..Default::default()
                })
        })
        .collect()
}

/// Revalidate every target as a single operation before any removal. Never fall back to a name.
fn removal_targets(hosts: &[HostStatus], selected: &HashSet<String>) -> Option<Targets> {
    let mut by_host = Targets::new();
    let mut remaining = selected.clone();
    for item in stale_findings(hosts) {
        if remaining.remove(&item.key()) {
            let host = hosts
                .iter()
                .find(|h| h.name == item.host && !h.ssh.is_empty())?;
            by_host.entry(host.ssh.clone()).or_default().push(item.id);
        }
    }
    for ids in by_host.values_mut() {
        ids.sort();
    }
    (remaining.is_empty() && !by_host.is_empty()).then_some(by_host)
}

fn can_stop_container(host: &HostStatus, id: &str) -> bool {
    host.reachable
        && !id.is_empty()
        && host
            .containers
            .iter()
            .any(|c| c.id == id && !c.protected && !c.stale)
}

impl FleetController {
    pub fn can_change_containers(&self) -> bool {
        !self.is_polling
            && !self.busy_action
            && !self.cleanup.deleting
            && !self.editor.saving
            && self.last_error.is_none()
            && self
                .monitor
                .last_success
                .is_some_and(|t| t.elapsed() < Duration::from_secs(60))
    }

    pub(super) fn sync_cleanup_findings(&mut self) {
        let stale = stale_findings(&self.hosts);
        let valid: HashSet<_> = stale.iter().map(|item| item.key()).collect();
        if !self.cleanup.selected.is_subset(&valid) {
            self.cleanup.confirm_delete = false;
            self.cleanup.selected.retain(|key| valid.contains(key));
        }
        self.cleanup.audit.stale_containers = stale;
        self.cleanup.audit.disk_warnings = self
            .hosts
            .iter()
            .filter(|h| h.reachable && h.disk_free_gb < 25.0)
            .map(|h| DiskWarningFinding {
                host: h.name.clone(),
                disk_free_gb: h.disk_free_gb,
                disk_used_pct: h.disk_used_pct,
            })
            .collect();
    }

    /// The main poll already carries all remote data shown by the cleanup dialog.
    pub fn refresh_clean_audit(&mut self, cx: &mut Context<Self>) {
        self.refresh_mutagen(true, cx);
    }

    pub(super) fn refresh_mutagen_background(&mut self, cx: &mut Context<Self>) {
        self.refresh_mutagen(false, cx);
    }

    fn refresh_mutagen(&mut self, explicit: bool, cx: &mut Context<Self>) {
        if self.cleanup.loading {
            return;
        }
        self.monitor.checking_mutagen();
        let show_loading = explicit || self.active_modal == ActiveModal::Clean;
        self.cleanup.loading = true;
        if show_loading {
            cx.notify();
        }

        let client = self.client.clone();
        let rt = self.runtime.clone();
        cx.spawn(async move |this, cx| {
            let result = rt
                .spawn(async move { client.fetch_mutagen_issues().await })
                .await
                .unwrap_or_else(|e| Err(anyhow::anyhow!("join error: {e}")));

            let _ = this.update(cx, |ctrl, cx| {
                ctrl.cleanup.loading = false;
                match result {
                    Ok(issues) => {
                        let changed = ctrl.cleanup.apply_mutagen_issues(true, Some(issues));
                        if changed || show_loading || ctrl.active_modal == ActiveModal::Clean {
                            cx.notify();
                        }
                    }
                    Err(err) => {
                        ctrl.cleanup.apply_mutagen_issues(false, None);
                        ctrl.set_toast(err.to_string(), true, cx);
                    }
                }
            });
        })
        .detach();
    }

    pub fn toggle_clean_item(&mut self, key: &str, cx: &mut Context<Self>) {
        self.cleanup.confirm_delete = false;
        if !self.cleanup.selected.remove(key) {
            self.cleanup.selected.insert(key.to_string());
        }
        cx.notify();
    }

    pub fn toggle_clean_select_all(&mut self, cx: &mut Context<Self>) {
        self.cleanup.confirm_delete = false;
        let total = self.cleanup.audit.stale_containers.len();
        if self.cleanup.selected.len() == total {
            self.cleanup.selected.clear();
        } else {
            self.cleanup.selected = self
                .cleanup
                .audit
                .stale_containers
                .iter()
                .map(|c| c.key())
                .collect();
        }
        cx.notify();
    }

    pub fn cancel_clean_confirm(&mut self, cx: &mut Context<Self>) {
        if self.cleanup.confirm_delete {
            self.cleanup.confirm_delete = false;
            cx.notify();
        }
    }

    pub fn request_delete_selected_stale_containers(&mut self, cx: &mut Context<Self>) {
        if self.active_modal != ActiveModal::Clean
            || !self.can_change_containers()
            || self.cleanup.selected.is_empty()
        {
            return;
        }
        if !self.cleanup.confirm_delete {
            self.cleanup.confirm_delete = true;
            cx.notify();
            return;
        }
        self.cleanup.confirm_delete = false;
        self.delete_selected_stale_containers(cx);
    }

    fn delete_selected_stale_containers(&mut self, cx: &mut Context<Self>) {
        let selected = self.cleanup.selected.clone();
        let Some(by_host) = removal_targets(&self.hosts, &selected) else {
            self.refresh_status(cx);
            return;
        };
        let invalid = L10n::pick(
            self.language,
            "Список контейнеров изменился. Повторите выбор.",
            "Containers changed. Review your selection.",
        );
        self.cleanup.deleting = true;
        cx.notify();

        let client = self.client.clone();
        let rt = self.runtime.clone();
        cx.spawn(async move |this, cx| {
            let result = rt
                .spawn(async move {
                    let latest = client.fetch_status_opts(true).await?;
                    if removal_targets(&latest.hosts, &selected).as_ref() != Some(&by_host) {
                        anyhow::bail!("{invalid}");
                    }
                    let mut removed = 0usize;
                    for (host_ssh, ids) in by_host {
                        removed += client.remove_containers(&host_ssh, &ids).await?;
                    }
                    Ok::<usize, anyhow::Error>(removed)
                })
                .await
                .unwrap_or_else(|e| Err(anyhow::anyhow!("join error: {e}")));

            let _ = this.update(cx, |ctrl, cx| {
                ctrl.cleanup.deleting = false;
                ctrl.cleanup.selected.clear();
                // Reconcile partial success and external changes on failure as well.
                ctrl.refresh_status(cx);
                match result {
                    Ok(n) => {
                        let msg = match ctrl.language {
                            Language::Ru => format!("Удалено устаревших контейнеров: {n}"),
                            Language::En => format!("Removed {n} stale container(s)"),
                        };
                        ctrl.set_toast(msg, false, cx);
                    }
                    Err(err) => {
                        ctrl.set_toast(err.to_string(), true, cx);
                    }
                }
            });
        })
        .detach();
    }

    pub fn stop_container(&mut self, host_ssh: String, id: String, cx: &mut Context<Self>) {
        if !self.can_change_containers()
            || !self
                .hosts
                .iter()
                .any(|host| host.ssh == host_ssh && can_stop_container(host, &id))
        {
            return;
        }
        self.busy_action = true;
        cx.notify();

        let client = self.client.clone();
        let rt = self.runtime.clone();
        cx.spawn(async move |this, cx| {
            let host_label = host_ssh.clone();
            let result = rt
                .spawn(async move { client.stop_containers(&host_ssh, &[id]).await })
                .await
                .unwrap_or_else(|e| Err(anyhow::anyhow!("join error: {e}")));

            let _ = this.update(cx, |ctrl, cx| {
                ctrl.busy_action = false;
                match result {
                    Ok(n) => {
                        let msg = L10n::containers_stopped(ctrl.language, n, &host_label);
                        ctrl.set_toast(msg, false, cx);
                        ctrl.refresh_status(cx);
                    }
                    Err(err) => ctrl.set_toast(err.to_string(), true, cx),
                }
            });
        })
        .detach();
    }

    pub fn inspect_mutagen_session(&mut self, name: String, cx: &mut Context<Self>) {
        let client = self.client.clone();
        let rt = self.runtime.clone();
        self.cleanup.mutagen_generation = self.cleanup.mutagen_generation.wrapping_add(1);
        let generation = self.cleanup.mutagen_generation;
        let name_clone = name.clone();
        cx.spawn(async move |this, cx| {
            let result = rt
                .spawn(async move { client.inspect_mutagen(&name_clone).await })
                .await
                .unwrap_or_else(|e| Err(anyhow::anyhow!("join error: {e}")));

            let _ = this.update(cx, |ctrl, cx| {
                if ctrl.cleanup.mutagen_generation != generation
                    || ctrl.active_modal != ActiveModal::Clean
                {
                    return;
                }
                let text = match result {
                    Ok(t) => t,
                    Err(e) => format!("{}: {e}", L10n::pick(ctrl.language, "Ошибка", "Error")),
                };
                ctrl.cleanup.mutagen_inspect_text = Some((name, text));
                cx.notify();
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fleet_core::DockerContainer;

    #[test]
    fn removal_fails_closed_for_replaced_protected_or_unreachable_container() {
        let mut hosts = [HostStatus {
            name: "worker".into(),
            ssh: "alias".into(),
            reachable: true,
            containers: vec![DockerContainer {
                id: "a".repeat(64),
                name: "db".into(),
                stale: true,
                ..Default::default()
            }],
            ..Default::default()
        }];
        let key = stale_findings(&hosts)[0].key();
        let selected = HashSet::from([key]);
        assert_eq!(
            removal_targets(&hosts, &selected).unwrap()["alias"],
            vec!["a".repeat(64)]
        );
        hosts[0].containers[0].protected = true;
        assert!(removal_targets(&hosts, &selected).is_none());
        hosts[0].containers[0].protected = false;
        hosts[0].reachable = false;
        assert!(removal_targets(&hosts, &selected).is_none());
        hosts[0].reachable = true;
        hosts[0].containers[0].id = "b".repeat(64);
        assert!(removal_targets(&hosts, &selected).is_none());
        hosts[0].containers[0].id.clear();
        assert!(stale_findings(&hosts).is_empty());
    }

    #[test]
    fn apply_mutagen_issues_notifies_only_when_state_changes() {
        let mut state = CleanupState::default();
        assert!(state.apply_mutagen_issues(true, Some(Vec::new())));
        assert!(!state.apply_mutagen_issues(true, Some(Vec::new())));
        let issue = MutagenIssue {
            name: "sync-a".into(),
            conflicts: 1,
            status: "Watching".into(),
            connected: true,
        };
        assert!(state.apply_mutagen_issues(true, Some(vec![issue.clone()])));
        assert!(!state.apply_mutagen_issues(true, Some(vec![issue])));
        assert!(state.apply_mutagen_issues(true, Some(Vec::new())));
    }

    #[test]
    fn stop_only_targets_the_same_temporary_container() {
        let mut host = HostStatus {
            reachable: true,
            containers: vec![DockerContainer {
                id: "original".into(),
                name: "test".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        assert!(can_stop_container(&host, "original"));
        host.containers[0].id = "replacement".into();
        assert!(!can_stop_container(&host, "original"));
        host.containers[0].protected = true;
        assert!(!can_stop_container(&host, "replacement"));
        host.containers[0].protected = false;
        host.containers[0].stale = true;
        assert!(!can_stop_container(&host, "replacement"));
        host.containers[0].stale = false;
        host.reachable = false;
        assert!(!can_stop_container(&host, "replacement"));
        host.reachable = true;
        host.containers[0].id.clear();
        assert!(!can_stop_container(&host, ""));
    }
}
