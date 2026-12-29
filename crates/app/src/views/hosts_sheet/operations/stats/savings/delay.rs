use super::*;
use fleet_core::monitor::daemon::statistics::{LaunchDelay, LaunchStage};

fn labels(delay: LaunchDelay, l: Language) -> (String, String) {
    let stage = match delay.stage {
        LaunchStage::Select => L10n::pick(l, "Выбор машины", "Worker selection"),
        LaunchStage::Wait => L10n::pick(l, "Ожидание", "Wait"),
        LaunchStage::Sync => L10n::pick(l, "Синхронизация", "Sync"),
        LaunchStage::AfterSync => L10n::pick(l, "Пауза после синхронизации", "Pause after sync"),
        LaunchStage::Prepare => L10n::pick(l, "Подготовка запроса", "Request preparation"),
        LaunchStage::Ssh => L10n::pick(l, "Передача и ответ SSH", "SSH transfer and reply"),
        LaunchStage::Setup => L10n::pick(l, "Подготовка на машине", "Worker setup"),
        LaunchStage::Execution => {
            L10n::pick(l, "Выполнение без подготовки", "Execution excluding setup")
        }
        LaunchStage::WorkerTotal => L10n::pick(l, "Время на машине", "Total worker time"),
    };
    let median = duration(delay.median_ms, l);
    let count = delay.samples;
    let reference = match l {
        Language::Ru => format!(
            "Медиана на этой машине — {median}  ·  Похожих запусков в недавней истории — {count}"
        ),
        Language::En => format!("Median on this worker — {median}  ·  {count} similar recent runs"),
    };
    (
        format!("{stage} · {}", duration(delay.measured_ms, l)),
        reference,
    )
}

fn insufficient_history(state: &State) -> bool {
    matches!(state, State::Single { job }
        if job.successful() && !job.launch_history_complete && job.launch_delay.is_none())
}

pub(super) fn details(state: &State, l: Language, t: &FleetTheme) -> Vec<Div> {
    if insufficient_history(state) {
        let title = L10n::pick(
            l,
            "Недостаточно похожих запусков",
            "Not enough similar runs",
        );
        let limit = L10n::pick(
            l,
            "Нужны 5 прошлых успешных запусков за период. Fleet проверяет только 12 последних задач машины.",
            "Each phase needs 5 earlier successful runs in this period. Fleet checks only the worker’s 12 most recent jobs.",
        );
        return vec![
            card(t)
                .gap(px(4.))
                .child(heading(t, title))
                .child(note(t, limit)),
        ];
    }
    let jobs = match state {
        State::Ready { job, .. } | State::Single { job } => [Some(("", job)), None],
        State::Pair { a, b } => [Some(("A · ", a)), Some(("B · ", b))],
        _ => return Vec::new(),
    };
    jobs.into_iter()
        .flatten()
        .filter_map(|(side, job)| {
            let (measured, reference) = labels(job.launch_delay?, l);
            let title = L10n::pick(l, "Дольше обычного", "Slower than usual");
            Some(
                card(t)
                    .gap(px(5.))
                    .child(
                        row()
                            .justify_between()
                            .child(heading(t, format!("{side}{title}")))
                            .child(heading(t, measured).text_color(t.orange.fg)),
                    )
                    .child(note(t, reference)),
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{
        JobTiming, Language, LaunchDelay, LaunchStage, State, insufficient_history, labels,
    };

    #[test]
    fn a_missing_baseline_is_visible_only_for_a_successful_single_job() {
        let job = |code, complete| {
            Box::new(JobTiming {
                exit_code: Some(code),
                launch_history_complete: complete,
                ..Default::default()
            })
        };
        assert!(insufficient_history(&State::Single { job: job(0, false) }));
        assert!(!insufficient_history(&State::Single { job: job(0, true) }));
        assert!(!insufficient_history(&State::Single { job: job(1, false) }));
        assert!(!insufficient_history(&State::Ready {
            job: job(0, false),
            local_seconds: 10
        }));
    }

    #[test]
    fn phase_measurement_and_recent_baseline_are_localized() {
        let delay = LaunchDelay {
            stage: LaunchStage::Ssh,
            measured_ms: 4800,
            median_ms: 600,
            samples: 5,
        };
        let (phase, reference) = labels(delay, Language::Ru);
        assert_eq!(phase, "Передача и ответ SSH · 4,8 с");
        assert!(reference.contains("600 мс") && reference.ends_with("— 5"));
        let (phase, reference) = labels(delay, Language::En);
        assert_eq!(phase, "SSH transfer and reply · 4.8 s");
        assert!(reference.contains("600 ms") && reference.contains("5 similar recent runs"));
    }
}
