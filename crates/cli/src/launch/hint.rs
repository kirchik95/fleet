use super::*;

/// Text about a free worker that can take the job of a busy one. `None` if there is none.
pub(super) async fn free_worker(
    c: &Client<'_>,
    req: &Requirements,
    busy: &HostConfig,
) -> Option<String> {
    let catalog = c.monitor.hosts().ok()?;
    // The command was written for the named worker. It may need a label that `--need` leaves out.
    let equal = |h: &HostConfig| {
        h.ssh != busy.ssh
            && h.os == busy.os
            && h.arch == busy.arch
            && busy.capabilities.iter().all(|cap| can(h, cap))
            && req.static_rejection(h).is_none()
    };
    let names: Vec<_> = catalog
        .iter()
        .filter(|m| equal(&m.config))
        .map(|m| m.config.name.clone())
        .collect();
    if names.is_empty() {
        return None;
    }
    // This is no selection, so the readings of the daemon are fresh enough. Do not wait long for
    // an unreachable worker.
    let monitor = c.monitor.clone().with_daemon(c.path("state-dir")?);
    let mut poll = monitor
        .start(Query {
            names,
            groups: req.groups.clone(),
            skip_docker: true,
            ..Default::default()
        })
        .await
        .ok()?;
    let deadline = tokio::time::Instant::now() + LIMIT;
    let mut rows = Vec::new();
    while let Ok(Ok(Some((_, row)))) = tokio::time::timeout_at(deadline, poll.next()).await {
        rows.push(row.host);
    }
    let free = &req.pick(&rows).ok()?.name;
    // Without the platform `auto` could move the job to another system.
    let mut need = if can(busy, &busy.os) && catalog.iter().any(|m| m.config.os != busy.os) {
        format!(" --need {}", busy.os)
    } else {
        String::new()
    };
    for (flag, name) in ["--group", "--fallback-group"].into_iter().zip(&req.groups) {
        need.push_str(&format!(" {flag} {name}"));
    }
    let busy = &busy.name;
    Some(format!(
        "{free} was free when {busy} refused this job. Use --host auto{need} unless the job needs {busy}"
    ))
}

const LIMIT: Duration = Duration::from_secs(2);

fn can(h: &HostConfig, cap: &str) -> bool {
    h.capabilities.iter().any(|c| c.eq_ignore_ascii_case(cap))
}
