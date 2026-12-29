use super::*;

fn status(job: &JobTiming, l: Language) -> String {
    match job.exit_code {
        None => L10n::pick(l, "Нет данных о завершении", "No completion recorded").into(),
        Some(_) if job.successful() => L10n::pick(l, "Успешно", "Succeeded").into(),
        Some(code) => {
            let reason = match job.result.as_deref() {
                Some("setup") => L10n::pick(l, "Сбой подготовки", "Setup failed"),
                Some("timeout") => L10n::pick(l, "Истёк лимит задачи", "Job timed out"),
                _ if code == 0 => return L10n::pick(l, "Прервано", "Interrupted").into(),
                _ => L10n::pick(l, "Ошибка", "Failed"),
            };
            format!(
                "{reason} · {} {code}",
                L10n::pick(l, "код выхода", "exit code")
            )
        }
    }
}

fn measured(ms: Option<u64>, l: Language) -> String {
    ms.map_or_else(|| "—".into(), |ms| duration(ms, l))
}

pub(super) fn single(job: &JobTiming, l: Language, t: &FleetTheme) -> Div {
    let phases = [
        (L10n::pick(l, "Выбор", "Selection"), job.select_ms),
        (L10n::pick(l, "Ожидание", "Wait"), job.wait_ms),
        (L10n::pick(l, "Синхронизация", "Sync"), job.sync_ms),
        (L10n::pick(l, "Отправка", "Submission"), job.submit_ms),
        (
            L10n::pick(l, "На машине", "On worker"),
            job.duration_s.and_then(|s| s.checked_mul(1000)),
        ),
        (L10n::pick(l, "Скачивание", "Download"), job.pull_ms),
    ];
    let missing = phases.iter().any(|(_, value)| value.is_none());
    let title = row()
        .child(heading(t, L10n::pick(l, "Замеры задачи", "Job timings")))
        .child(name(format!("{} · {}", job.host, job.job_id)))
        .child(note(t, status(job, l)));
    let values = row()
        .id("single-job-timings")
        .debug_selector(|| "single-job-timings".into())
        .children(phases.into_iter().map(|(label, ms)| {
            div()
                .flex_1()
                .min_w_0()
                .child(note(t, label))
                .child(measured(ms, l))
        }));
    let setup = L10n::pick(
        l,
        "Время на машине включает подготовку.",
        "Time on the worker includes setup.",
    );
    card(t).child(title).child(values).child(note(t, setup)).when(missing, |body| {
        let message = L10n::pick(
            l,
            "Прочерк означает, что данных нет. Проверьте период и компьютер, с которого запускали задачу.",
            "A dash means no data. Check the period and the computer you used to start the job.",
        );
        body.child(note(t, message).id("single-job-missing").debug_selector(|| "single-job-missing".into()))
    })
}

fn mode(label: &str, l: Language) -> Option<&'static str> {
    Some(match label {
        "agent" => L10n::pick(l, "Агент", "Agent"),
        "script" => L10n::pick(l, "Сценарий", "Script"),
        "mixed" => L10n::pick(l, "Агент и сценарий", "Agent and script"),
        _ => return None,
    })
}

fn bytes(n: u64, l: Language) -> String {
    let mut digits = n.to_string();
    for index in (1..digits.len()).rev().skip(2).step_by(3) {
        digits.insert_str(index, L10n::pick(l, " ", ","));
    }
    format!("{} {}", digits, L10n::pick(l, "Б", "B"))
}

fn cells(job: &JobTiming, l: Language) -> [String; 5] {
    let Some(data) = &job.submit_details else {
        return std::array::from_fn(|_| "—".into());
    };
    [
        mode(&data.mode, l).unwrap_or("—").into(),
        duration(data.prepare_ms, l),
        duration(data.ssh_ms, l),
        bytes(data.request_bytes, l),
        measured(data.after_sync_ms, l),
    ]
}

/// These are components of the existing submission, not additional phases.
pub(super) fn details(
    a: &JobTiming,
    b: Option<&JobTiming>,
    l: Language,
    t: &FleetTheme,
) -> Option<Div> {
    let rows = [("A", a)].into_iter().chain(b.map(|b| ("B", b)));
    let mut details = rows
        .clone()
        .filter_map(|(_, job)| job.submit_details.as_ref())
        .peekable();
    details.peek()?;
    let pause = details.any(|data| data.after_sync_ms.is_some());
    let columns = |first: Div, prepare: String, ssh: String, size: String, gap: String| {
        row()
            .child(first.flex_1().min_w_0().truncate())
            .child(cell(126., prepare))
            .child(cell(100., ssh))
            .child(cell(106., size))
            .when(pause, |r| r.child(cell(132., gap)))
    };
    let mut caption = L10n::pick(
        l,
        "Замер может включать повторы на этой и других машинах.",
        "Measurements may include earlier attempts, even on other workers.",
    )
    .to_owned();
    if pause {
        caption.push_str(L10n::pick(
            l,
            " Пауза после синхронизации не входит в сумму.",
            " The gap after sync is excluded from the total.",
        ));
    }
    Some(
        card(t)
            .line_height(px(16.))
            .gap(px(3.))
            .py(px(9.))
            .child(
                columns(
                    heading(t, L10n::pick(l, "Отправка", "Submission")),
                    L10n::pick(l, "Подготовка запроса", "Request preparation").into(),
                    L10n::pick(l, "Обмен по SSH", "SSH exchange").into(),
                    L10n::pick(l, "Запрос", "Request").into(),
                    L10n::pick(l, "После синхронизации", "After sync").into(),
                )
                .text_size(px(11.))
                .text_color(t.text_muted),
            )
            .children(rows.map(|(side, job)| {
                let [label, prepare, ssh, size, gap] = cells(job, l);
                let text = if b.is_some() {
                    format!("{side} · {label}")
                } else {
                    label
                };
                let id = if side == "A" {
                    "submission-A"
                } else {
                    "submission-B"
                };
                columns(div().child(text), prepare, ssh, size, gap)
                    .id(id)
                    .debug_selector(move || id.into())
                    .text_color(t.text)
            }))
            .child(note(t, caption)),
    )
}

#[cfg(test)]
mod tests {
    use super::{JobTiming, Language, bytes, cells, measured, mode, status};
    use fleet_core::monitor::daemon::statistics::SubmitDetails;

    #[test]
    fn setup_and_timeout_use_the_recorded_reason_not_the_exit_code() {
        for (result, code, ru, en) in [
            ("setup", 3, "Сбой подготовки", "Setup failed"),
            ("timeout", 124, "Истёк лимит задачи", "Job timed out"),
            ("exit", 124, "Ошибка", "Failed"),
        ] {
            let job = JobTiming {
                result: Some(result.into()),
                exit_code: Some(code),
                ..Default::default()
            };
            assert_eq!(
                status(&job, Language::Ru),
                format!("{ru} · код выхода {code}")
            );
            assert_eq!(
                status(&job, Language::En),
                format!("{en} · exit code {code}")
            );
        }
    }

    #[test]
    fn missing_timings_and_details_are_dashes_while_zeroes_are_measurements() {
        let mut job = JobTiming::default();
        assert_eq!(cells(&job, Language::Ru), ["—"; 5]);
        assert_eq!(measured(None, Language::En), "—");
        assert_eq!(measured(Some(0), Language::En), "0 s");
        job.submit_details = Some(SubmitDetails {
            mode: "agent".into(),
            prepare_ms: 0,
            ssh_ms: 180,
            request_bytes: 864,
            after_sync_ms: None,
        });
        assert_eq!(
            cells(&job, Language::Ru),
            ["Агент", "0 с", "180 мс", "864 Б", "—"]
        );
        job.submit_details.as_mut().unwrap().after_sync_ms = Some(0);
        assert_eq!(
            cells(&job, Language::En),
            ["Agent", "0 s", "180 ms", "864 B", "0 s"]
        );
    }

    #[test]
    fn no_record_of_completion_does_not_mean_failure() {
        for l in [Language::En, Language::Ru] {
            let mut job = JobTiming::default();
            let missing = status(&job, l);
            job.exit_code = Some(1);
            let failure = status(&job, l);
            assert_ne!(failure, missing);
            assert!(failure.ends_with(" 1"));
            job.exit_code = Some(0);
            let success = status(&job, l);
            assert_ne!(missing, success);
            job.result = Some("exit".into());
            assert_ne!(success, status(&job, l));
        }
    }

    #[test]
    fn submission_labels_distinguish_mixed_attempts_and_byte_counts_are_exact() {
        for lang in [Language::En, Language::Ru] {
            let labels = ["agent", "script", "mixed"].map(|key| mode(key, lang).unwrap());
            assert_ne!(labels[0], labels[1]);
            assert_ne!(labels[1], labels[2]);
            assert_ne!(labels[0], labels[2]);
            assert!(mode("other", lang).is_none());
        }
        assert_eq!(bytes(0, Language::Ru), "0 Б");
        assert_eq!(bytes(864, Language::En), "864 B");
        assert_eq!(bytes(12_480, Language::Ru), "12 480 Б");
        assert_eq!(bytes(1_234_567, Language::En), "1,234,567 B");
    }
}
