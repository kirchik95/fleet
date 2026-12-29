use super::*;
use fleet_core::{HostState, Language, ThemePreference};
use std::fs;

fn click(cx: &mut VisualTestContext, id: &'static str) {
    let point = cx
        .debug_bounds(id)
        .unwrap_or_else(|| panic!("missing {id}"))
        .center();
    cx.simulate_click(point, Modifiers::default());
    cx.run_until_parked();
}

fn checked(bench: &Bench, cx: &mut VisualTestContext) -> Option<String> {
    bench.view.read_with(cx, |view, cx| {
        let request = view.run_form.build_request(cx);
        assert_eq!(request.host, "auto");
        assert!(!request.forecast_choice);
        view.run_form.checked_host(&request).map(str::to_owned)
    })
}

fn wait_for(cx: &mut VisualTestContext, id: &'static str) {
    let end = Instant::now() + Duration::from_secs(5);
    while cx.debug_bounds(id).is_none() {
        assert!(Instant::now() < end, "missing {id}");
        std::thread::sleep(Duration::from_millis(10));
        cx.run_until_parked();
    }
}

#[gpui_kit::test]
fn worker_forecast_is_optional_and_choosing_only_edits_the_form(cx: &mut TestAppContext) {
    use serde_json::json;
    let (b, cx) = Bench::new("forecast", cx);
    let script = b.dir.join("fleet");
    fs::write(
        &script,
        r#"#!/bin/sh
cd "$HOME" || exit 1
echo "$1 $2" >> calls
[ "$1" = run ] && [ "$2" = --dry-run ] || exit 1
cat reply
"#,
    )
    .unwrap();
    queue::configure(&b, cx, script);
    let row = |host| {
        json!({"host":host,"outcome":{"eligible":{
            "score":1.0,"group":0,"used":0,"max":2,"load":0.2,"cores":4,
            "affinity":false,"images_ready":false
        }}})
    };
    let mut reply = json!({
        "ok":true,"dry_run":true,"host":"a",
        "pick_details":{"candidates":[row("a"),row("b")]},
        "forecast":{"workers":[{"host":"a","estimate":null},{"host":"b","estimate":null}],
            "recommended":null,"savings_ms":null}
    });
    fs::write(b.dir.join("reply"), reply.to_string()).unwrap();
    b.ctrl.update(cx, |c, cx| {
        c.hosts.truncate(2);
        for host in &mut c.hosts {
            host.state = HostState::Idle;
        }
        c.open_run_task_modal(None, cx);
    });
    cx.run_until_parked();
    b.view.update_in(cx, |v, w, cx| {
        v.run_form
            .cmd_input
            .update(cx, |input, cx| input.set_value("cargo test", w, cx));
        v.run_form
            .locks_input
            .update(cx, |input, cx| input.set_value("test-db", w, cx));
        v.run_form.queue_priority = Some("normal");
        cx.notify();
    });
    cx.run_until_parked();
    click(cx, "toggle-worker-reasons");
    wait_for(cx, "forecast-empty");
    assert!(cx.debug_bounds("forecast-confidence-note").is_none());
    assert!(cx.debug_bounds("forecast-choose").is_none());
    assert!(cx.debug_bounds("forecast-map").is_none());
    let estimate = |host, seconds: u64| {
        json!({"host":host,"estimate":{
            "samples":6,"total_ms":seconds*1000,"select_ms":400,"wait_ms":0,"sync_ms":null,
            "submit_ms":600,"worker_ms":(seconds-1)*1000,"setup_ms":null,
            "low_ms":(seconds-2)*1000,"high_ms":(seconds+2)*1000
        }})
    };
    reply["forecast"] = json!({"workers":[estimate("a",75),estimate("b",50)],
        "recommended":"b","savings_ms":25000});
    // Older CLIs send just the measurements. The confidence column must be
    // computed locally, without changing the existing recommendation.
    reply["forecast"]["workers"][0]["estimate"]["samples"] = json!(3);
    reply["forecast"]["workers"][1]["estimate"]["samples"] = json!(8);
    fs::write(b.dir.join("reply"), reply.to_string()).unwrap();
    click(cx, "check-worker-again");
    wait_for(cx, "forecast-choose");
    assert_eq!(checked(&b, cx).as_deref(), Some("a"));
    assert!(cx.debug_bounds("forecast-stages").is_none());
    click(cx, "forecast-toggle");
    click(cx, "forecast-map");
    assert!(cx.debug_bounds("forecast-map-recommended").is_some());
    click(cx, "forecast-map-back");
    assert!(cx.debug_bounds("forecast-stages").is_some());
    for language in [Language::En, Language::Ru] {
        for theme in [ThemePreference::Dark, ThemePreference::Light] {
            b.ctrl.update(cx, |c, cx| {
                c.language = language;
                c.theme_preference = theme;
                cx.notify();
            });
            cx.run_until_parked();
            let bounds = cx.debug_bounds("forecast-stages").unwrap();
            assert!(bounds.right() < px(1160.) && bounds.bottom() < px(800.));
            let note = cx.debug_bounds("forecast-confidence-note").unwrap();
            for id in ["forecast-confidence-0", "forecast-confidence-1"] {
                let cell = cx.debug_bounds(id).unwrap();
                assert!(cell.size.width >= px(80.));
                assert!(cell.right() <= note.right() && cell.bottom() <= note.top());
            }
            assert!(note.bottom() <= bounds.top());
            assert_eq!(checked(&b, cx).as_deref(), Some("a"));
        }
    }
    click(cx, "forecast-toggle");
    assert!(cx.debug_bounds("forecast-stages").is_none());
    click(cx, "forecast-choose");
    assert!(cx.debug_bounds("forecast-choose").is_none());
    assert!(cx.debug_bounds("forecast-selected").is_some());
    b.view.read_with(cx, |v, cx| {
        let req = v.run_form.build_request(cx);
        assert_eq!(req.host, "b");
        assert!(req.forecast_choice);
        assert!(
            fleet_core::settings::drafts::QueueDraft::pending(&req)
                .unwrap()
                .forecast_choice
        );
        assert_eq!(req.cmd, "cargo test");
        assert_eq!(req.locks, ["test-db"]);
        assert_eq!(req.queue_priority.as_deref(), Some("normal"));
        assert!(!req.prefer_measured);
        assert_eq!(v.controller.read(cx).active_modal, ActiveModal::RunTask);
        assert!(!v.controller.read(cx).busy_action);
    });
    // Choosing the same worker by hand is an explicit switch to a manual target.
    click(cx, "run-host-chip-1");
    assert!(cx.debug_bounds("forecast-selected").is_none());
    b.view.read_with(cx, |v, cx| {
        let req = v.run_form.build_request(cx);
        assert_eq!(req.host, "b");
        assert!(!req.forecast_choice);
    });
    assert_eq!(
        fs::read_to_string(b.dir.join("calls")).unwrap(),
        "run --dry-run\nrun --dry-run\n"
    );
}

#[gpui_kit::test]
fn forecast_read_errors_preserve_other_estimates_and_map_choices(cx: &mut TestAppContext) {
    use serde_json::json;
    let (b, cx) = Bench::new("forecast-unavailable", cx);
    let script = b.dir.join("fleet");
    fs::write(&script, "#!/bin/sh\ncat \"$HOME/reply\"\n").unwrap();
    queue::configure(&b, cx, script);
    b.ctrl.update(cx, |c, cx| {
        c.hosts.truncate(3);
        for host in &mut c.hosts {
            host.state = HostState::Idle;
        }
        c.open_run_task_modal(None, cx);
    });
    cx.run_until_parked();
    b.view.update_in(cx, |v, w, cx| {
        v.run_form
            .cmd_input
            .update(cx, |input, cx| input.set_value("cargo test", w, cx));
        cx.notify();
    });
    cx.run_until_parked();
    let write = |workers, recommended, savings| {
        let rows = ["a", "b", "c"].map(|host| {
            json!({"host":host,"outcome":{"eligible":{
                "score":1.0,"group":0,"used":0,"max":2,"load":0.2,"cores":4,
                "affinity":false,"images_ready":false
            }}})
        });
        let reply = json!({
            "ok":true,"dry_run":true,"host":"a",
            "pick_details":{"candidates":rows},
            "forecast":{"workers":workers,"recommended":recommended,"savings_ms":savings}
        });
        fs::write(b.dir.join("reply"), reply.to_string()).unwrap();
    };
    let failed = |host| json!({"host":host,"estimate":null,"statistics_unavailable":true});
    let estimate = |host, seconds: u64| {
        json!({"host":host,"cache_state":{"cargo":"not_applicable","images":"present"},"estimate":{
            "samples":6,"total_ms":seconds*1000,"select_ms":400,"wait_ms":0,"sync_ms":null,
            "submit_ms":600,"worker_ms":(seconds-1)*1000,"setup_ms":null,
            "low_ms":(seconds-2)*1000,"high_ms":(seconds+2)*1000
        }})
    };
    write([failed("a"), failed("b"), failed("c")], None, None);
    click(cx, "toggle-worker-reasons");
    wait_for(cx, "forecast-unavailable");
    for language in [Language::En, Language::Ru] {
        for theme in [ThemePreference::Dark, ThemePreference::Light] {
            b.ctrl.update(cx, |c, cx| {
                c.language = language;
                c.theme_preference = theme;
                cx.notify();
            });
            cx.run_until_parked();
            let hint = cx.debug_bounds("forecast-unavailable").unwrap();
            assert!(hint.right() <= px(1160.) && hint.bottom() <= px(800.));
            assert!(cx.debug_bounds("forecast-empty").is_none());
            assert!(cx.debug_bounds("forecast-confidence-note").is_none());
            assert!(cx.debug_bounds("forecast-map").is_none());
        }
    }
    write(
        [
            failed("a"),
            json!({"host":"b","estimate":null}),
            failed("c"),
        ],
        None,
        None,
    );
    click(cx, "check-worker-again");
    wait_for(cx, "forecast-unavailable-0");
    assert!(cx.debug_bounds("forecast-toggle").is_none());
    assert!(cx.debug_bounds("forecast-choose").is_none());
    write(
        [estimate("a", 75), estimate("b", 50), failed("c")],
        Some("b"),
        Some(25_000),
    );
    click(cx, "check-worker-again");
    wait_for(cx, "forecast-choose");
    for language in [Language::En, Language::Ru] {
        b.ctrl.update(cx, |c, cx| {
            c.language = language;
            cx.notify();
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("forecast-unavailable-2").is_some());
        assert!(cx.debug_bounds("forecast-confidence-0").is_some());
        assert!(cx.debug_bounds("forecast-confidence-1").is_some());
        assert!(cx.debug_bounds("forecast-confidence-2").is_none());
        assert!(cx.debug_bounds("forecast-cache-0").is_some());
        assert!(cx.debug_bounds("forecast-cache-1").is_some());
        assert!(cx.debug_bounds("forecast-cache-2").is_none());
        click(cx, "forecast-map");
        assert!(cx.debug_bounds("forecast-map-recommended").is_some());
        click(cx, "forecast-map-back");
        assert_eq!(checked(&b, cx).as_deref(), Some("a"));
    }
}

fn map_bench<'a>(tag: &str, cx: &'a mut TestAppContext) -> (Bench, &'a mut VisualTestContext) {
    let (b, cx) = Bench::new(tag, cx);
    cx.update(|_, cx| crate::register_keybindings(cx));
    b.ctrl.update(cx, |c, cx| {
        c.hosts = serde_json::from_str(include_str!("../../../screenshots/workers.json")).unwrap();
        crate::screenshots::forecast_workers(c);
        c.open_run_task_modal(None, cx);
    });
    cx.run_until_parked();
    (b, cx)
}

#[gpui_kit::test]
fn forecast_map_keeps_the_form_and_never_selects_or_runs(cx: &mut TestAppContext) {
    let (b, cx) = map_bench("forecast-map", cx);
    for (measured, dashboard) in [(false, Dashboard::Map), (true, Dashboard::Machines)] {
        let request = b.view.update_in(cx, |view, window, cx| {
            view.dashboard = dashboard;
            view.map_zoom = Some(1.7);
            view.run_form.prefer_measured = measured;
            view.run_form.queue_priority = Some("normal");
            view.fill_choice_example(true, window, cx);
            window.focus(&view.run_form.cmd_input.read(cx).focus_handle(cx), cx);
            cx.notify();
            view.run_form.build_request(cx)
        });
        cx.run_until_parked();
        assert_eq!(request.prefer_measured, measured);
        assert_eq!(cx.debug_bounds("forecast-choose").is_none(), measured);
        cx.simulate_keystrokes("cmd-shift-m");
        cx.run_until_parked();
        assert!(cx.debug_bounds("forecast-map-back").is_some());
        assert!(cx.debug_bounds("forecast-choose").is_none());
        for language in [Language::Ru, Language::En] {
            for theme in [ThemePreference::Light, ThemePreference::Dark] {
                b.ctrl.update(cx, |c, cx| {
                    c.language = language;
                    c.theme_preference = theme;
                    cx.notify();
                });
                cx.run_until_parked();
                for id in [
                    "forecast-map-recommended",
                    "forecast-map-auto",
                    "forecast-map-savings",
                ] {
                    let bounds = cx.debug_bounds(id).unwrap();
                    assert!(bounds.right() < px(1160.) && bounds.bottom() < px(800.));
                }
            }
        }
        click(cx, "forecast-map-recommended");
        cx.simulate_keystrokes("enter cmd-n cmd-k cmd-shift-p");
        cx.run_until_parked();
        b.view.update_in(cx, |v, w, cx| {
            assert!(!v.run_form.can_submit(v.controller.read(cx), cx));
            v.submit_run_form(w, cx);
            let c = v.controller.read(cx);
            let f = v.run_form.forecast_for_map(c, cx).unwrap();
            assert_eq!((f.auto, f.auto_ms), ("mini", 75_000));
            assert_eq!((f.recommended, f.recommended_ms), ("forge", 50_000));
            assert_eq!(f.savings_ms, 25_000);
            assert_eq!(c.selected_host, "mini");
            assert_eq!(c.active_modal, ActiveModal::RunTask);
            assert_eq!(c.queue_state.pending, 0);
            assert!(!c.busy_action);
            assert!(v.dashboard == dashboard);
            assert_eq!(v.map_zoom, Some(1.7));
        });
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(cx.debug_bounds("forecast-map-back").is_none());
        assert!(cx.debug_bounds("forecast-stages").is_some());
        assert_eq!(cx.debug_bounds("forecast-choose").is_none(), measured);
        b.view.update_in(cx, |v, window, cx| {
            assert!(
                v.run_form
                    .cmd_input
                    .read(cx)
                    .focus_handle(cx)
                    .is_focused(window)
            );
            assert_eq!(v.run_form.build_request(cx), request);
            assert!(v.run_form.can_submit(v.controller.read(cx), cx));
        });
    }
}

#[gpui_kit::test]
fn forecast_map_restores_typing_on_back_or_backdrop_and_forgets_closed_forms(
    cx: &mut TestAppContext,
) {
    let (b, cx) = map_bench("forecast-map-focus", cx);
    let open = |cx: &mut VisualTestContext| {
        b.view.update_in(cx, |view, window, cx| {
            view.fill_choice_example(true, window, cx);
            window.focus(&view.run_form.label_input.read(cx).focus_handle(cx), cx);
            cx.notify();
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("cmd-shift-m");
        cx.run_until_parked();
        assert!(cx.debug_bounds("forecast-map-back").is_some());
        b.view.update_in(cx, |v, window, _| {
            assert!(v.focus_handle.is_focused(window))
        });
    };
    for backdrop in [false, true] {
        open(cx);
        if backdrop {
            cx.simulate_click(point(px(64.), px(400.)), Modifiers::default());
            cx.run_until_parked();
        } else {
            click(cx, "forecast-map-back");
        }
        assert!(cx.debug_bounds("forecast-map-back").is_none());
        b.view.update_in(cx, |v, window, cx| {
            assert!(
                v.run_form
                    .label_input
                    .read(cx)
                    .focus_handle(cx)
                    .is_focused(window)
            );
        });
        cx.simulate_input("edited");
        cx.run_until_parked();
        b.view.read_with(cx, |v, cx| {
            assert!(v.run_form.build_request(cx).label.contains("edited"));
        });
    }

    open(cx);
    b.ctrl.update(cx, |c, cx| c.close_modal(cx));
    cx.run_until_parked();
    b.view.update_in(cx, |v, window, _| {
        assert!(v.run_form.forecast_map.is_none());
        assert!(v.focus_handle.is_focused(window));
    });
    b.ctrl.update(cx, |c, cx| c.open_run_task_modal(None, cx));
    cx.run_until_parked();
    b.view.update_in(cx, |v, window, cx| {
        assert!(v.run_form.forecast_map.is_none());
        assert!(
            !v.run_form
                .label_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
        );
    });
}

#[gpui_kit::test]
fn forecast_map_retires_stale_advice_without_closing_the_task(cx: &mut TestAppContext) {
    let (b, cx) = map_bench("forecast-map-stale", cx);
    for change in ["recommended", "auto", "form", "timeout"] {
        b.view.update_in(cx, |v, w, cx| {
            v.fill_choice_example(true, w, cx);
            cx.notify();
        });
        cx.run_until_parked();
        click(cx, "forecast-map");
        assert!(cx.debug_bounds("forecast-map-recommended").is_some());
        match change {
            "recommended" | "auto" => b.ctrl.update(cx, |c, cx| {
                let i = if change == "recommended" { 0 } else { 2 };
                c.hosts[i].starting_jobs = 1;
                cx.notify();
            }),
            "form" => b.view.update_in(cx, |v, w, cx| {
                v.run_form
                    .cmd_input
                    .update(cx, |i, cx| i.set_value("revised", w, cx));
            }),
            "timeout" => b.view.update(cx, |v, cx| {
                v.run_form.expire_forecast();
                cx.notify();
            }),
            _ => unreachable!(),
        }
        cx.run_until_parked();
        assert!(cx.debug_bounds("forecast-map-stale").is_some(), "{change}");
        assert!(cx.debug_bounds("forecast-map-recommended").is_none());
        assert!(cx.debug_bounds("forecast-map-savings").is_none());
        b.ctrl.update(cx, |c, cx| {
            c.hosts[0].starting_jobs = 0;
            c.hosts[2].starting_jobs = 0;
            cx.notify();
        });
        cx.run_until_parked();
        click(cx, "forecast-map-back");
        cx.simulate_keystrokes("cmd-shift-m");
        cx.run_until_parked();
        assert!(cx.debug_bounds("forecast-map-back").is_none());
        assert!(cx.debug_bounds("forecast-map").is_none());
        assert!(cx.debug_bounds("forecast-choose").is_none());
        b.view.read_with(cx, |v, cx| {
            assert_eq!(v.controller.read(cx).active_modal, ActiveModal::RunTask);
            let req = v.run_form.build_request(cx);
            assert_eq!(req.host, "auto");
            if change == "form" {
                assert_eq!(req.cmd, "revised");
            }
        });
    }
}

#[gpui_kit::test]
fn editing_the_forecast_workload_keeps_the_worker_but_clears_the_choice(cx: &mut TestAppContext) {
    let (b, cx) = Bench::new("edited-forecast", cx);
    b.ctrl.update(cx, |c, cx| {
        c.hosts = serde_json::from_str(include_str!("../../../screenshots/workers.json")).unwrap();
        crate::screenshots::forecast_workers(c);
        c.open_run_task_modal(None, cx);
    });
    cx.run_until_parked();
    b.view.update_in(cx, |v, w, cx| {
        v.fill_choice_example(true, w, cx);
        cx.notify();
    });
    cx.run_until_parked();
    click(cx, "forecast-choose");
    b.view.update_in(cx, |v, w, cx| {
        let form = &mut v.run_form;
        form.label_input
            .update(cx, |i, cx| i.set_value("CI", w, cx));
        form.queue_priority = Some("normal");
        form.bg_in_rex = false;
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("forecast-selected").is_some());
    b.view.update_in(cx, |v, w, cx| {
        let form = &mut v.run_form;
        let original = form.build_request(cx);
        assert!(original.forecast_choice);
        assert_eq!(original.host, "forge");
        // Check the request even if Enter precedes the next render.
        for (field, value) in [
            (&form.locks_input, "compiler"),
            (&form.cwd_input, "backend"),
            (&form.sync_dir_input, "~/Projects/other"),
        ] {
            let before = field.read(cx).value().to_string();
            field.update(cx, |i, cx| i.set_value(value, w, cx));
            assert!(!form.build_request(cx).forecast_choice);
            field.update(cx, |i, cx| i.set_value(before, w, cx));
        }
        form.exclusive = true;
        assert!(!form.build_request(cx).forecast_choice);
        form.exclusive = false;
        form.groups.push("home".into());
        assert!(!form.build_request(cx).forecast_choice);
        form.groups.clear();
        form.capture_changes = true;
        assert!(!form.build_request(cx).forecast_choice);
        form.capture_changes = false;
        form.sync_before_run = false;
        assert!(!form.build_request(cx).forecast_choice);
        form.sync_before_run = true;
        assert_eq!(form.build_request(cx), original);
        form.cmd_input
            .update(cx, |i, cx| i.set_value("cargo build", w, cx));
        let edited = form.build_request(cx);
        assert!(!edited.forecast_choice);
        assert!(!edited.cli_preview().contains("--forecast-choice"));
        assert!(form.can_submit(v.controller.read(cx), cx));
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("forecast-selected").is_none());
    b.view.read_with(cx, |v, cx| {
        let edited = v.run_form.build_request(cx);
        assert_eq!(edited.host, "forge");
        assert_eq!(edited.cmd, "cargo build");
        assert_eq!(edited.queue_priority.as_deref(), Some("normal"));
        assert!(!edited.forecast_choice);
        assert!(
            !fleet_core::settings::drafts::QueueDraft::pending(&edited)
                .unwrap()
                .forecast_choice
        );
    });
}

#[gpui_kit::test]
fn enter_after_command_edit_uses_named_worker_rules_before_render(cx: &mut TestAppContext) {
    let (b, cx) = Bench::new("forecast-enter", cx);
    let script = b.dir.join("fleet");
    fs::write(
        &script,
        r#"#!/bin/sh
[ "$1 $2" = "run --host" ] || exit 2
printf '%s\n' "$@" > "$HOME/request"
echo '{"ok":true,"host":"a","job_id":"test-1"}'
"#,
    )
    .unwrap();
    queue::configure(&b, cx, script);
    b.ctrl.update(cx, |c, cx| {
        let host = &mut c.hosts[0];
        host.state = HostState::Light;
        host.max_jobs = 2;
        host.starting_jobs = 1;
        c.open_run_task_modal(None, cx);
    });
    cx.run_until_parked();
    b.view.update_in(cx, |v, w, cx| {
        let form = &mut v.run_form;
        form.cmd_input
            .update(cx, |i, cx| i.set_value("cargo test", w, cx));
        let accepted = form.build_request(cx);
        form.set_target("a".into(), Some(accepted.into()));
        assert!(form.build_request(cx).forecast_choice);
        assert!(!form.can_submit(v.controller.read(cx), cx));
        form.cmd_input
            .update(cx, |i, cx| i.set_value("cargo build", w, cx));
        assert!(!form.build_request(cx).forecast_choice);
        assert!(form.can_submit(v.controller.read(cx), cx));
        // Use the Enter handler before GPUI gets a chance to render the edit.
        v.submit_run_form(w, cx);
    });
    queue::settle(&b, cx, |c| !c.busy_action);
    let args = fs::read_to_string(b.dir.join("request")).unwrap();
    assert!(args.starts_with("run\n--host\na\n"));
    assert!(args.ends_with("--\ncargo build\n"));
    assert!(!args.contains("--forecast-choice"));
}

#[gpui_kit::test]
fn forecast_needs_two_free_workers_even_if_one_has_spare_slots(cx: &mut TestAppContext) {
    let (b, cx) = Bench::new("forecast-load", cx);
    b.ctrl.update(cx, |c, cx| {
        c.hosts = serde_json::from_str(include_str!("../../../screenshots/workers.json")).unwrap();
        crate::screenshots::forecast_workers(c);
        c.open_run_task_modal(None, cx);
    });
    cx.run_until_parked();
    b.view.update_in(cx, |v, w, cx| {
        v.fill_choice_example(true, w, cx);
        cx.notify();
    });
    cx.run_until_parked();
    assert_eq!(checked(&b, cx).as_deref(), Some("mini"));
    assert!(cx.debug_bounds("forecast-choose").is_some());
    for index in [0, 2] {
        for state in [HostState::Light, HostState::Busy] {
            b.ctrl.update(cx, |c, cx| {
                let host = &mut c.hosts[index];
                assert_eq!(host.effective_max_jobs(), 2);
                host.state = state;
                if state == HostState::Light {
                    host.jobs.push(Default::default());
                }
                cx.notify();
            });
            cx.run_until_parked();
            assert!(cx.debug_bounds("forecast-stale").is_some());
            assert!(cx.debug_bounds("forecast-choose").is_none());
            b.ctrl.update(cx, |c, cx| {
                c.hosts[index].jobs.clear();
                c.hosts[index].state = HostState::Light;
                cx.notify();
            });
            cx.run_until_parked();
            assert!(cx.debug_bounds("forecast-choose").is_some());
        }
    }

    click(cx, "forecast-choose");
    b.view.update_in(cx, |v, w, cx| {
        let form = &mut v.run_form;
        let req = form.build_request(cx);
        assert!(req.forecast_choice);
        assert_eq!(req.host, "forge");
        assert!(form.can_submit(v.controller.read(cx), cx));
        form.cwd_input
            .update(cx, |i, cx| i.set_value("~/shared", w, cx));
        // The edited destination invalidates the choice. A named launch may
        // use it, but a request still marked as recommended must never do so.
        let edited = form.build_request(cx);
        assert!(!edited.forecast_choice);
        assert!(form.can_submit(v.controller.read(cx), cx));
        form.set_target("forge".into(), Some(edited.into()));
        assert!(form.build_request(cx).forecast_choice);
        assert!(!form.can_submit(v.controller.read(cx), cx));
        form.cwd_input.update(cx, |i, cx| i.set_value("", w, cx));
        form.set_target("forge".into(), Some(req.into()));
    });
    b.ctrl.update(cx, |c, cx| {
        c.hosts[0].starting_jobs = 1;
        cx.notify();
    });
    cx.run_until_parked();
    b.view.update(cx, |v, cx| {
        assert!(!v.run_form.can_submit(v.controller.read(cx), cx));
        v.run_form.queue_priority = Some("normal");
        assert!(v.run_form.can_submit(v.controller.read(cx), cx));
        assert!(v.run_form.build_request(cx).forecast_choice);
    });
    b.ctrl.update(cx, |c, cx| c.close_modal(cx));
    cx.run_until_parked();
    b.ctrl
        .update(cx, |c, cx| c.open_run_task_modal(Some("forge".into()), cx));
    cx.run_until_parked();
    b.view.read_with(cx, |v, cx| {
        let req = v.run_form.build_request(cx);
        assert_eq!(req.host, "forge");
        assert!(!req.forecast_choice);
        assert!(v.run_form.can_submit(v.controller.read(cx), cx));
    });
}

#[gpui_kit::test]
fn worker_forecast_does_not_override_isolation_or_stale_inputs(cx: &mut TestAppContext) {
    let (b, cx) = Bench::new("forecast-stale", cx);
    b.ctrl.update(cx, |c, cx| {
        c.hosts = serde_json::from_str(include_str!("../../../screenshots/workers.json")).unwrap();
        crate::screenshots::forecast_workers(c);
        c.open_run_task_modal(None, cx);
    });
    cx.run_until_parked();
    let show = |cx: &mut VisualTestContext, measured| {
        b.view.update_in(cx, |view, w, cx| {
            view.run_form.prefer_measured = measured;
            view.fill_choice_example(true, w, cx);
            cx.notify();
        });
        cx.run_until_parked();
    };
    show(cx, true);
    assert!(cx.debug_bounds("forecast-auto-only").is_some());
    assert!(cx.debug_bounds("forecast-choose").is_none());
    show(cx, false);
    assert!(cx.debug_bounds("forecast-choose").is_some());
    assert_eq!(checked(&b, cx).as_deref(), Some("mini"));
    b.view.read_with(cx, |v, cx| {
        let request = v.run_form.build_request(cx);
        assert_eq!(
            request.sync_local_dir.as_deref(),
            Some("~/Projects/catalog")
        );
        assert!(request.cwd.is_empty());
    });
    b.ctrl.update(cx, |c, cx| {
        c.hosts[0].reachable = false;
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("forecast-stale").is_some());
    assert!(cx.debug_bounds("forecast-choose").is_none());
    b.ctrl.update(cx, |c, cx| {
        c.hosts[0].reachable = true;
        cx.notify();
    });
    show(cx, false);
    b.view.update_in(cx, |v, w, cx| {
        v.run_form
            .sync_dir_input
            .update(cx, |i, cx| i.set_value("~/Projects/other", w, cx));
    });
    cx.run_until_parked();
    assert!(checked(&b, cx).is_none());
    assert!(cx.debug_bounds("forecast-choose").is_none());
    show(cx, false);
    b.view.update(cx, |v, cx| {
        v.run_form.capture_changes = true;
        cx.notify();
    });
    cx.run_until_parked();
    assert!(checked(&b, cx).is_none());
    assert!(cx.debug_bounds("forecast-choose").is_none());
}

#[gpui_kit::test]
fn checking_auto_is_explicit_and_never_pins_the_worker(cx: &mut TestAppContext) {
    let (bench, cx) = Bench::new("check-worker", cx);
    let script = bench.dir.join("fleet");
    fs::write(&script, r#"#!/bin/sh
cd "$HOME" || exit 1
echo "$1 $2" >> calls
[ "$1" = run ] && [ "$2" = --dry-run ] || exit 1
while [ -f hosts.json ] && [ ! -f release ]; do sleep 0.02; done
echo '{"ok":true,"dry_run":true,"host":"b","pick_details":{"candidates":[{"host":"b","outcome":{"eligible":{"score":1.5,"group":0,"used":0,"max":2,"load":0.2,"cores":4,"affinity":true,"images_ready":false}}},{"host":"a","outcome":{"rejected":"reserved"}}]}}'
"#).unwrap();
    queue::configure(&bench, cx, script);
    bench
        .ctrl
        .update(cx, |c, cx| c.open_run_task_modal(None, cx));
    cx.run_until_parked();
    bench.view.update_in(cx, |v, w, cx| {
        v.run_form
            .cmd_input
            .update(cx, |i, cx| i.set_value("original", w, cx));
    });
    cx.run_until_parked();
    let calls = bench.dir.join("calls");
    assert!(!calls.exists());
    click(cx, "toggle-worker-reasons");
    bench.eventually(cx, |_| calls.exists());
    bench.view.update_in(cx, |v, w, cx| {
        v.run_form
            .cmd_input
            .update(cx, |i, cx| i.set_value("revised", w, cx));
    });
    cx.run_until_parked();
    fs::write(bench.dir.join("release"), "").unwrap();
    click(cx, "toggle-worker-reasons");
    let end = Instant::now() + Duration::from_secs(5);
    while checked(&bench, cx).is_none() {
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(10));
        cx.run_until_parked();
    }
    for language in [Language::En, Language::Ru] {
        for theme in [ThemePreference::Dark, ThemePreference::Light] {
            bench.ctrl.update(cx, |c, cx| {
                c.language = language;
                c.theme_preference = theme;
                assert!(!c.busy_action);
                cx.notify();
            });
            cx.run_until_parked();
            assert_eq!(checked(&bench, cx).as_deref(), Some("b"));
            let bounds = cx.debug_bounds("check-worker-again").unwrap();
            assert!(bounds.right() < px(1160.) && bounds.bottom() < px(800.));
        }
    }
    bench.ctrl.update(cx, |c, cx| {
        c.hosts[1].ssh = "replacement".into();
        cx.notify();
    });
    cx.run_until_parked();
    assert!(checked(&bench, cx).is_none());
    assert_eq!(
        fs::read_to_string(calls).unwrap(),
        "run --dry-run\nrun --dry-run\n"
    );
}
