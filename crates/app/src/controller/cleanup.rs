use super::{ActiveModal, FleetController};
use fleet_core::{DiskWarningFinding, HostStatus, L10n, Language, StaleContainerFinding};
use gpui_kit::Context;
use std::collections::{BTreeMap, HashSet};
use std::time::Duration;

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

impl FleetController {
    pub fn can_change_containers(&self) -> bool {
        !self.is_polling
            && !self.busy_action
            && !self.clean_deleting
            && !self.hosts_saving
            && self.last_error.is_none()
            && self
                .monitor
                .last_success
                .is_some_and(|t| t.elapsed() < Duration::from_secs(60))
    }

    pub(super) fn sync_cleanup_findings(&mut self) {
        let stale = stale_findings(&self.hosts);
        let valid: HashSet<_> = stale.iter().map(|item| item.key()).collect();
        if !self.clean_selected.is_subset(&valid) {
            self.clean_confirm_delete = false;
            self.clean_selected.retain(|key| valid.contains(key));
        }
        self.clean_audit.stale_containers = stale;
        self.clean_audit.disk_warnings = self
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
        if self.clean_loading {
            return;
        }
        self.monitor.checking_mutagen();
        self.clean_loading = true;
        cx.notify();

        let client = self.client.clone();
        let rt = self.runtime.clone();
        cx.spawn(async move |this, cx| {
            let result = rt
                .spawn(async move { client.fetch_mutagen_issues().await })
                .await
                .unwrap_or_else(|e| Err(anyhow::anyhow!("join error: {e}")));

            let _ = this.update(cx, |ctrl, cx| {
                ctrl.clean_loading = false;
                ctrl.clean_audit.ok = result.is_ok();
                match result {
                    Ok(issues) => ctrl.clean_audit.mutagen_issues = issues,
                    Err(err) => ctrl.set_toast(err.to_string(), true, cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn toggle_clean_item(&mut self, key: &str, cx: &mut Context<Self>) {
        self.clean_confirm_delete = false;
        if !self.clean_selected.remove(key) {
            self.clean_selected.insert(key.to_string());
        }
        cx.notify();
    }

    pub fn toggle_clean_select_all(&mut self, cx: &mut Context<Self>) {
        self.clean_confirm_delete = false;
        let total = self.clean_audit.stale_containers.len();
        if self.clean_selected.len() == total {
            self.clean_selected.clear();
        } else {
            self.clean_selected = self
                .clean_audit
                .stale_containers
                .iter()
                .map(|c| c.key())
                .collect();
        }
        cx.notify();
    }

    pub fn cancel_clean_confirm(&mut self, cx: &mut Context<Self>) {
        if self.clean_confirm_delete {
            self.clean_confirm_delete = false;
            cx.notify();
        }
    }

    pub fn request_delete_selected_stale_containers(&mut self, cx: &mut Context<Self>) {
        if self.active_modal != ActiveModal::Clean
            || !self.can_change_containers()
            || self.clean_selected.is_empty()
        {
            return;
        }
        if !self.clean_confirm_delete {
            self.clean_confirm_delete = true;
            cx.notify();
            return;
        }
        self.clean_confirm_delete = false;
        self.delete_selected_stale_containers(cx);
    }

    fn delete_selected_stale_containers(&mut self, cx: &mut Context<Self>) {
        let selected = self.clean_selected.clone();
        let Some(by_host) = removal_targets(&self.hosts, &selected) else {
            self.refresh_status(cx);
            return;
        };
        let invalid = L10n::pick(
            self.language,
            "Список контейнеров изменился. Повторите выбор.",
            "Containers changed. Review your selection.",
        );
        self.clean_deleting = true;
        cx.notify();

        let client = self.client.clone();
        let rt = self.runtime.clone();
        cx.spawn(async move |this, cx| {
            let result = rt
                .spawn(async move {
                    let latest = client.fetch_status_opts(true).await?;
                    if !latest.response.ok
                        || removal_targets(&latest.response.hosts, &selected).as_ref()
                            != Some(&by_host)
                    {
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
                ctrl.clean_deleting = false;
                ctrl.clean_selected.clear();
                ctrl.clean_confirm_delete = false;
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

    pub fn stop_containers_on_host(
        &mut self,
        host_ssh: String,
        ids: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        if !self.can_change_containers()
            || ids.is_empty()
            || !self.hosts.iter().any(|host| {
                host.reachable
                    && host.ssh == host_ssh
                    && ids.iter().all(|id| {
                        !id.is_empty()
                            && host.containers.iter().any(|container| {
                                !container.protected && !container.stale && container.id == *id
                            })
                    })
            })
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
                .spawn(async move { client.stop_containers(&host_ssh, &ids).await })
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
        self.mutagen_generation = self.mutagen_generation.wrapping_add(1);
        let generation = self.mutagen_generation;
        let name_clone = name.clone();
        cx.spawn(async move |this, cx| {
            let result = rt
                .spawn(async move { client.inspect_mutagen(&name_clone).await })
                .await
                .unwrap_or_else(|e| Err(anyhow::anyhow!("join error: {e}")));

            let _ = this.update(cx, |ctrl, cx| {
                if ctrl.mutagen_generation != generation || ctrl.active_modal != ActiveModal::Clean
                {
                    return;
                }
                let text = match result {
                    Ok(t) => t,
                    Err(e) => format!("{}: {e}", L10n::pick(ctrl.language, "Ошибка", "Error")),
                };
                ctrl.mutagen_inspect_text = Some((name, text));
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
}
