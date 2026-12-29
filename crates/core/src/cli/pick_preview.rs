//! A deliberately narrow view of the launcher's selection. Never forward the dry-run
//! command, project settings, SSH errors or human-readable CLI output to this panel.
use super::{FleetClient, RunTaskRequest};
use crate::{
    HostStatus, L10n, Language,
    monitor::{
        PickRejection, Requirements,
        daemon::statistics::{CacheState, ForecastConfidence, TimeEstimate},
    },
};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::time::Duration;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MeasuredPick {
    Standard,
    Faster {
        standard_host: String,
        standard_s: u64,
        selected_s: u64,
    },
}

impl MeasuredPick {
    pub fn message(&self, lang: Language) -> String {
        match self {
            Self::Standard => L10n::pick(
                lang,
                "Fleet сохранил обычный выбор. Сопоставимых запусков мало или у других машин нет явного преимущества.",
                "Fleet kept the standard choice. There were too few comparable runs or no clear advantage.",
            )
            .into(),
            Self::Faster {
                standard_s,
                selected_s,
                ..
            } => match lang {
                Language::Ru => format!(
                    "История изменила выбор. Медиана трёх запусков — {selected_s} с против {standard_s} с без ожидания и копирования."
                ),
                Language::En => format!(
                    "Run history changed the choice. Median of three runs each — {selected_s}s vs {standard_s}s, excluding wait and sync."
                ),
            },
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PickOutcome {
    Eligible {
        score: f64,
        group: usize,
        used: usize,
        max: u32,
        load: f64,
        cores: u32,
        affinity: bool,
        images_ready: bool,
    },
    Rejected(PickRejection),
    Ambiguous,
    MissingRequirements,
    ResourceBusy,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PickCandidate {
    pub host: String,
    pub outcome: PickOutcome,
}

impl PickCandidate {
    pub fn rejected(name: &str, why: PickRejection) -> Self {
        // Resource and capability names may come from a private project profile.
        let outcome = match why {
            PickRejection::Resource(_) => PickOutcome::ResourceBusy,
            PickRejection::Missing(_) => PickOutcome::MissingRequirements,
            other => PickOutcome::Rejected(other),
        };
        Self {
            host: name.into(),
            outcome,
        }
    }

    pub fn evaluate(req: &Requirements, host: &HostStatus) -> Self {
        match req.evaluate(host) {
            Err(reason) => Self::rejected(&host.name, reason),
            Ok(score) => Self {
                host: host.name.clone(),
                outcome: PickOutcome::Eligible {
                    score,
                    group: req.group_priority(&host.capabilities).unwrap_or_default(),
                    used: host.occupied_slots(),
                    max: host.effective_max_jobs(),
                    load: host.load1(),
                    cores: host.cores.max(1),
                    affinity: host.affinity,
                    images_ready: host.images_ready,
                },
            },
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Forecast {
    pub workers: Vec<WorkerForecast>,
    pub recommended: Option<String>,
    pub savings_ms: Option<u64>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct WorkerForecast {
    pub host: String,
    #[serde(default, serialize_with = "serialize_estimate")]
    pub estimate: Option<TimeEstimate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_state: Option<CacheState>,
    /// Do not forward the underlying SQLite error, which may contain a private path.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub statistics_unavailable: bool,
}

// Only add confidence to the public preview. Stored estimates keep their original
// format. On input the worker's timings suffice, including for older CLI versions.
fn serialize_estimate<S: serde::Serializer>(
    estimate: &Option<TimeEstimate>,
    serializer: S,
) -> std::result::Result<S::Ok, S::Error> {
    #[derive(Serialize)]
    struct PreviewEstimate<'a> {
        #[serde(flatten)]
        estimate: &'a TimeEstimate,
        confidence: ForecastConfidence,
    }

    estimate
        .as_ref()
        .map(|estimate| PreviewEstimate {
            estimate,
            confidence: estimate.confidence(),
        })
        .serialize(serializer)
}

impl WorkerForecast {
    /// State observed during selection. This does not predict a cache hit.
    pub fn cache_hint(&self, language: Language) -> Option<String> {
        use crate::monitor::daemon::statistics::CacheSignal::*;

        let state = self.cache_state?;
        let text = |ru, en| L10n::pick(language, ru, en);
        let cargo = match state.cargo {
            NotApplicable => None,
            Present => Some(text("Кеш Cargo доступен", "Cargo cache available")),
            Missing => Some(text(
                "Нет свободного кеша Cargo",
                "No available Cargo cache",
            )),
            Unknown => Some(text(
                "Не удалось проверить кеш Cargo",
                "Cargo cache status unknown",
            )),
        };
        let images = match state.images {
            NotApplicable => None,
            Present => Some(text("Есть метки всех образов", "All image markers present")),
            Missing => Some(text(
                "Не хватает меток образов",
                "Some image markers missing",
            )),
            Unknown => Some(text(
                "Не удалось проверить метки образов",
                "Image marker status unknown",
            )),
        };
        match (cargo, images) {
            (None, None) => None,
            (Some(one), None) | (None, Some(one)) => Some(one.into()),
            (Some(a), Some(b)) => Some(format!("{a} · {b}")),
        }
    }

    /// Only the timing comparison. Callers must also check live capacity and group priority.
    pub fn savings_over(&self, selected: &Self) -> Option<u64> {
        if [self, selected]
            .iter()
            .any(|row| row.cache_state.is_some_and(|s| !s.known()))
        {
            return None;
        }
        let stable = |t: &TimeEstimate| {
            t.samples >= 3
                && t.total_ms > 0
                && t.low_ms <= t.total_ms
                && t.total_ms <= t.high_ms
                && t.total_ms - t.low_ms <= t.total_ms / 5
                && t.high_ms - t.total_ms <= t.total_ms / 5
        };
        let candidate = self.estimate.as_ref()?;
        let base = selected.estimate.as_ref()?;
        if self.host == selected.host
            || !stable(candidate)
            || !stable(base)
            || candidate.sync_ms.is_some() != base.sync_ms.is_some()
            || candidate.high_ms >= base.low_ms
        {
            return None;
        }
        // A named launch can skip the catalog probe. Require a gain even
        // without selection and queue delays. worker_ms already includes setup.
        let cost = |t: &TimeEstimate| {
            t.sync_ms
                .unwrap_or_default()
                .checked_add(t.submit_ms)?
                .checked_add(t.worker_ms)
        };
        let gain = |before: u64, after: u64| {
            let saved = before.checked_sub(after)?;
            (saved >= before.div_ceil(5).max(5_000)).then_some(saved)
        };
        let total_saved = gain(base.total_ms, candidate.total_ms)?;
        let cost_saved = gain(cost(base)?, cost(candidate)?)?;
        Some(total_saved.min(cost_saved))
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct PickDetails {
    pub candidates: Vec<PickCandidate>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub measured: Option<MeasuredPick>,
}

#[derive(Debug)]
pub struct PickPreview {
    pub host: Option<String>,
    pub details: Option<PickDetails>,
    pub forecast: Option<Forecast>,
}

// Existing catalogs may use spaces or non-ASCII names. Reject paths and control
// characters here. The app also checks exact membership in its worker list.
pub(crate) fn valid_preview_name(name: &str) -> bool {
    !name.is_empty()
        && name == name.trim()
        && !name.starts_with('-')
        && !name.contains(['/', '\\', '\u{2028}', '\u{2029}'])
        && !name.chars().any(char::is_control)
}

// A forecast can offer a button that changes the target. Only accept estimates
// for eligible candidates from this dry run, never an arbitrary name from JSON.
fn consistent_forecast(
    forecast: &Forecast,
    selected: &str,
    details: &PickDetails,
    synced: bool,
) -> bool {
    let eligible: std::collections::HashMap<_, _> = details
        .candidates
        .iter()
        .filter_map(|row| match row.outcome {
            PickOutcome::Eligible { group, .. } => Some((row.host.as_str(), group)),
            _ => None,
        })
        .collect();
    let Some(choice) = forecast.workers.iter().find(|row| row.host == selected) else {
        return false;
    };
    let mut names = std::collections::HashSet::new();
    if !forecast.workers.iter().all(|row| {
        names.insert(&row.host)
            && eligible.contains_key(row.host.as_str())
            && !row.host.eq_ignore_ascii_case("auto")
            && !(row.statistics_unavailable && row.estimate.is_some())
            && row
                .estimate
                .as_ref()
                .is_none_or(|e| e.is_valid() && e.sync_ms.is_some() == synced)
    }) {
        return false;
    }

    match (&forecast.recommended, forecast.savings_ms) {
        (None, None) => true,
        (Some(name), Some(savings)) => {
            let group = eligible[selected];
            eligible.values().all(|g| *g >= group)
                && eligible.get(name.as_str()) == Some(&group)
                && forecast
                    .workers
                    .iter()
                    .any(|row| row.host == *name && row.savings_over(choice) == Some(savings))
        }
        _ => false,
    }
}

impl PickPreview {
    fn decode(bytes: &[u8], success: bool, demo: bool, synced: bool) -> Result<Self> {
        let mut data: serde_json::Value = serde_json::from_slice(bytes)?;
        ensure!(
            data["dry_run"] == true && data["ok"] == success,
            "Invalid dry run"
        );
        let host = if success {
            ensure!((data["simulated"] == true) == demo, "Unexpected CLI mode");
            let name = data["host"].as_str().unwrap_or_default();
            ensure!(valid_preview_name(name), "Invalid worker name");
            Some(name.to_owned())
        } else {
            ensure!(data["stage"] == "select", "Dry run failed");
            None
        };
        // Older versions only supply host. Unknown fields in a newer explanation
        // must never turn a valid worker choice into an error.
        let details = serde_json::from_value::<PickDetails>(data["pick_details"].take())
            .ok()
            .filter(|details| {
                let mut names = std::collections::HashSet::new();
                !details.candidates.is_empty()
                    && details
                        .candidates
                        .iter()
                        .all(|row| valid_preview_name(&row.host) && names.insert(&row.host))
                    && match &details.measured {
                        Some(MeasuredPick::Faster { standard_host, .. }) => {
                            names.contains(standard_host)
                        }
                        _ => true,
                    }
                    && match &host {
                        Some(name) => details.candidates.iter().any(|row| {
                            row.host == *name && matches!(row.outcome, PickOutcome::Eligible { .. })
                        }),
                        None => details
                            .candidates
                            .iter()
                            .all(|row| !matches!(row.outcome, PickOutcome::Eligible { .. })),
                    }
            });
        ensure!(success || details.is_some(), "No selection report");
        let forecast = host
            .as_deref()
            .zip(details.as_ref())
            .and_then(|(name, details)| {
                serde_json::from_value::<Forecast>(data["forecast"].take())
                    .ok()
                    .filter(|f| consistent_forecast(f, name, details, synced))
            });
        Ok(Self {
            host,
            details,
            forecast,
        })
    }
}

impl FleetClient {
    pub async fn explain_task(&self, req: &RunTaskRequest) -> Result<PickPreview> {
        let args = self.dry_run_args(req)?;
        if req.prefer_measured {
            self.check_measured_support().await?;
        }
        let output = tokio::time::timeout(
            Duration::from_secs(60),
            self.fleet_cmd().kill_on_drop(true).args(args).output(),
        )
        .await??;
        let synced = req
            .sync_local_dir
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty());
        PickPreview::decode(
            &output.stdout,
            output.status.success(),
            self.is_demo(),
            synced,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::monitor::Monitor;
    use serde_json::json;

    #[test]
    fn confidence_is_derived_only_for_present_estimates_and_never_used_for_ranking() {
        let legacy = json!({"host":"one","estimate":{
            "samples":3,"total_ms":75000,"select_ms":400,"wait_ms":0,"sync_ms":null,
            "submit_ms":600,"worker_ms":74000,"setup_ms":null,
            "low_ms":73000,"high_ms":77000
        }});
        let original: WorkerForecast = serde_json::from_value(legacy.clone()).unwrap();
        let mut report = json!(original);
        assert_eq!(report["estimate"]["confidence"], "low");
        report["estimate"]["confidence"] = json!("high");
        let decoded: WorkerForecast = serde_json::from_value(report).unwrap();
        assert_eq!(json!(decoded), json!(original));
        assert_eq!(json!(decoded.estimate), legacy["estimate"]);
        let missing: WorkerForecast = serde_json::from_value(json!({"host":"one"})).unwrap();
        assert_eq!(json!(missing), json!({"host":"one","estimate":null}));

        let mut faster = original.clone();
        faster.host = "two".into();
        let e = faster.estimate.as_mut().unwrap();
        e.total_ms = 50_000;
        e.low_ms = 48_000;
        e.high_ms = 52_000;
        e.worker_ms = 49_000;
        for (samples, confidence) in [(3, "low"), (5, "medium"), (8, "high")] {
            faster.estimate.as_mut().unwrap().samples = samples;
            assert_eq!(json!(faster)["estimate"]["confidence"], confidence);
            assert_eq!(faster.savings_over(&original), Some(25_000));
        }
    }

    #[test]
    fn only_a_consistent_forecast_can_suggest_an_eligible_worker() {
        let worker = |host, seconds: u64| {
            json!({"host":host,"estimate":{
                "samples":6,"total_ms":seconds*1000,"select_ms":400,"wait_ms":0,"sync_ms":1600,
                "submit_ms":1000,"worker_ms":(seconds-3)*1000,"setup_ms":1000,
                "low_ms":(seconds-2)*1000,"high_ms":(seconds+2)*1000
            }})
        };
        let candidate = |host| {
            json!({"host":host,"outcome":{"eligible":{
                "score":1.0,"group":0,"used":0,"max":2,"load":0.5,
                "cores":8,"affinity":false,"images_ready":false
            }}})
        };
        let data = json!({
            "ok":true, "dry_run":true, "host":"one",
            "pick_details":{"candidates":[candidate("one"),candidate("two"),
                {"host":"three","outcome":{"rejected":"reserved"}}]},
            "forecast":{"workers":[worker("one",75),worker("two",50)],
                "recommended":"two","savings_ms":25000,"cmd":"private"}
        });
        let decode = |row: &serde_json::Value| {
            PickPreview::decode(row.to_string().as_bytes(), true, false, true).unwrap()
        };
        let preview = decode(&data);
        assert!(!format!("{preview:?}").contains("private"));
        assert_eq!(
            preview.forecast.unwrap().recommended.as_deref(),
            Some("two")
        );
        assert!(
            PickPreview::decode(data.to_string().as_bytes(), true, false, false)
                .unwrap()
                .forecast
                .is_none()
        );
        for (path, bad) in [
            ("/forecast", json!(null)),
            ("/forecast", json!("unsupported")),
            ("/forecast/workers/0/host", json!("two")),
            ("/forecast/workers/1/host", json!("three")),
            ("/forecast/workers/1/host", json!("/private")),
            ("/forecast/recommended", json!("one")),
            ("/forecast/recommended", json!("unknown")),
            ("/forecast/savings_ms", json!(20)),
            ("/forecast/savings_ms", json!(null)),
            ("/forecast/workers/0/estimate", json!(null)),
            ("/forecast/workers/0/estimate/samples", json!(2)),
            ("/forecast/workers/1/estimate/low_ms", json!(90_000)),
            ("/forecast/workers/1/estimate/high_ms", json!(80_000)),
            (
                "/pick_details/candidates/1/outcome/eligible/group",
                json!(1),
            ),
        ] {
            let mut changed = data.clone();
            *changed.pointer_mut(path).unwrap() = bad;
            let preview = decode(&changed);
            assert!(preview.forecast.is_none(), "{path}");
            assert_eq!(preview.host.as_deref(), Some("one"));
            assert!(preview.details.is_some());
        }
        let mut no_history = data;
        no_history["forecast"] = json!({"workers":[{"host":"one","estimate":null}],
            "recommended":null,"savings_ms":null});
        let legacy = decode(&no_history).forecast.unwrap();
        assert!(!legacy.workers[0].statistics_unavailable);
        assert_eq!(json!(legacy), no_history["forecast"]);
        no_history["forecast"]["workers"][0]["statistics_unavailable"] = json!(true);
        no_history["forecast"]["workers"]
            .as_array_mut()
            .unwrap()
            .push(worker("two", 50));
        let partial = decode(&no_history).forecast.unwrap();
        assert!(partial.workers[0].statistics_unavailable);
        assert!(partial.workers[1].estimate.is_some());
        assert!(partial.recommended.is_none());
        // Never allow an unavailable measurement to drive a UI action.
        no_history["forecast"]["workers"][1]["statistics_unavailable"] = json!(true);
        assert!(decode(&no_history).forecast.is_none());
    }

    #[test]
    fn standard_choice_does_not_claim_a_comparison_was_possible() {
        let standard = MeasuredPick::Standard;
        let ru = standard.message(Language::Ru);
        assert!(
            ru.contains("Сопоставимых запусков мало") && ru.contains("нет явного преимущества")
        );
        let en = standard.message(Language::En);
        assert!(en.contains("too few comparable runs") && en.contains("no clear advantage"));
    }

    #[test]
    fn names_from_existing_catalogs_keep_the_choice_and_alternative_reasons() {
        let mut data = json!({
            "ok":true, "dry_run":true, "host":"Mac mini",
            "pick_details":{"candidates":[
                {"host":"Mac mini","outcome":{"eligible":{
                    "score":1.0, "group":0, "used":0, "max":2, "load":0.5,
                    "cores":8, "affinity":false, "images_ready":false
                }}},
                {"host":"Сборка 2","outcome":{"rejected":"reserved"}}
            ]}
        });
        let decode = |row: &serde_json::Value| {
            PickPreview::decode(row.to_string().as_bytes(), true, false, false)
        };
        let preview = decode(&data).unwrap();
        assert_eq!(preview.host.as_deref(), Some("Mac mini"));
        let details = preview.details.unwrap();
        assert_eq!(details.candidates[1].host, "Сборка 2");
        assert!(matches!(
            details.candidates[1].outcome,
            PickOutcome::Rejected(PickRejection::Reserved)
        ));
        data["pick_details"]["measured"] = json!({"faster":{
            "standard_host":"not listed", "standard_s":50, "selected_s":24
        }});
        assert!(decode(&data).unwrap().details.is_none());
        data["pick_details"]["measured"] = serde_json::Value::Null;
        for unsafe_name in [
            "",
            "  ",
            "a\nb",
            "a\u{2028}b",
            "a\0b",
            "/private",
            "C:\\private",
            "--option",
        ] {
            data["pick_details"]["candidates"][1]["host"] = unsafe_name.into();
            assert!(decode(&data).unwrap().details.is_none());
            data["host"] = unsafe_name.into();
            assert!(decode(&data).is_err());
            data["host"] = "Mac mini".into();
        }
        data["pick_details"] = serde_json::Value::Null;
        assert_eq!(decode(&data).unwrap().host.as_deref(), Some("Mac mini"));
    }

    #[test]
    fn preview_keeps_every_launch_argument_but_never_performs_a_separate_sync() {
        let client = FleetClient::configured(
            Monitor::read_only("hosts.json".into(), "unused-ssh".into(), None),
            "unused-fleet".into(),
            String::new(),
            Vec::new(),
        );
        let mut req = RunTaskRequest {
            host: "auto".into(),
            groups: vec!["local".into(), "reserve".into()],
            label: "Test".into(),
            cwd: String::new(),
            cmd: "--".into(),
            bg: false,
            exclusive: false,
            locks: vec!["port-8000".into()],
            sync_local_dir: Some("/project".into()),
            capture_changes: true,
            prefer_measured: false,
            forecast_choice: false,
            queue_priority: Some("high".into()),
        };
        let args = client.dry_run_args(&req).unwrap();
        assert_eq!(
            args,
            [
                "run",
                "--dry-run",
                "--host",
                "auto",
                "--sync",
                "/project",
                "--isolated",
                "--capture-changes",
                "--caller",
                "fleet-next",
                "--bg",
                "--json",
                "--no-rex",
                "--group",
                "local",
                "--fallback-group",
                "reserve",
                "--lock",
                "port-8000",
                "--queue",
                "--priority",
                "high",
                "--fast-single",
                "--label",
                "Test",
                "--",
                "--",
            ]
        );
        req.queue_priority = None;
        req.capture_changes = false;
        req.cwd = "~/other".into();
        assert!(client.dry_run_args(&req).is_err());
        req.sync_local_dir = None;
        req.host = "named".into();
        assert!(client.dry_run_args(&req).is_err());
    }

    #[test]
    fn only_a_valid_dry_run_can_supply_the_advisory_worker() {
        let mut data = json!({
            "ok":true, "dry_run":true, "host":"one", "cmd":"secret", "cwd":"/private",
            "pick_reason":"opaque private message", "setup":"secret", "error":"secret"
        });
        let decode = |row: &serde_json::Value| {
            PickPreview::decode(row.to_string().as_bytes(), true, false, false)
        };
        for details in [
            serde_json::Value::Null,
            json!({"candidates":[{"host":"one", "outcome":"unknown"}]}),
            json!({"candidates":[{"host":"one", "outcome":"resource_busy"}]}),
        ] {
            data["pick_details"] = details;
            let preview = decode(&data).unwrap();
            assert_eq!(preview.host.as_deref(), Some("one"));
            assert!(preview.details.is_none());
            assert!(!format!("{preview:?}").contains("secret"));
        }
        data["host"] = "/private".into();
        assert!(decode(&data).is_err());
        data["host"] = "one".into();
        data["dry_run"] = false.into();
        assert!(decode(&data).is_err());
    }

    #[test]
    fn selection_failure_keeps_only_safe_constraints() {
        let rows = [
            PickCandidate::rejected("a", PickRejection::Resource("private".into())),
            PickCandidate::rejected("b", PickRejection::Missing(vec!["private".into()])),
        ];
        let mut data = json!({"ok":false, "dry_run":true, "stage":"select", "error":"private",
            "pick_details":{"candidates":rows}});
        let result = PickPreview::decode(data.to_string().as_bytes(), false, false, false).unwrap();
        assert!(result.host.is_none());
        assert_eq!(result.details.as_ref().unwrap().candidates.len(), 2);
        assert!(!format!("{result:?}").contains("private"));
        data["stage"] = "sync".into();
        assert!(PickPreview::decode(data.to_string().as_bytes(), false, false, false).is_err());
    }
}
