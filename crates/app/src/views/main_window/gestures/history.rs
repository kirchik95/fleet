use super::*;
use crate::controller::DockTab;
use fleet_core::{HistoryJob, Language, ThemePreference};

fn click(cx: &mut VisualTestContext, id: &'static str) {
    let position = cx
        .debug_bounds(id)
        .unwrap_or_else(|| panic!("missing {id}"))
        .center();
    cx.simulate_click(position, Modifiers::default());
    cx.run_until_parked();
}

fn choose(cx: &mut VisualTestContext, id: &'static str, keys: &str) {
    click(cx, id);
    cx.simulate_keystrokes(keys);
    cx.run_until_parked();
}

#[gpui_kit::test]
fn history_filters_keep_machine_search_and_open_the_exact_job_after_a_refresh(
    cx: &mut TestAppContext,
) {
    let (b, cx) = Bench::new("history-filters", cx);
    cx.update(|_, cx| cx.set_reduce_motion(true));
    b.view.update_in(cx, |v, w, cx| {
        v.dashboard = Dashboard::Machines;
        v.machine_search
            .update(cx, |input, cx| input.set_value("a", w, cx));
        cx.notify();
    });
    b.ctrl.update(cx, |c, cx| {
        c.dock_tab = DockTab::History;
        let target = HistoryJob {
            project: "catalog".into(),
            host: "b".into(),
            id: "shared".into(),
            caller: "codex".into(),
            label: "build".into(),
            ..Default::default()
        };
        c.history = vec![
            HistoryJob {
                host: "a".into(),
                ..target.clone()
            },
            target.clone(),
            HistoryJob {
                project: "search".into(),
                id: "other-project".into(),
                ..target.clone()
            },
            HistoryJob {
                caller: "user".into(),
                id: "manual".into(),
                ..target.clone()
            },
            HistoryJob {
                exit_code: 1,
                id: "failed".into(),
                ..target
            },
        ];
        cx.notify();
    });
    cx.run_until_parked();
    // The first item clears just that menu. Other values use the full snapshot.
    choose(cx, "history-project", "down down enter");
    assert!(cx.debug_bounds("history-row-2").is_none());
    choose(cx, "history-host", "up enter");
    assert!(cx.debug_bounds("history-row-0").is_none());
    choose(cx, "history-agent", "down down enter");
    assert!(cx.debug_bounds("history-row-3").is_none());
    choose(cx, "history-result", "down down enter");
    assert!(cx.debug_bounds("history-row-4").is_none());
    assert!(cx.debug_bounds("history-row-1").is_some());

    cx.simulate_resize(size(px(920.), px(620.)));
    for language in [Language::En, Language::Ru] {
        for theme in [ThemePreference::Light, ThemePreference::Dark] {
            b.ctrl.update(cx, |c, cx| {
                c.language = language;
                c.theme_preference = theme;
                cx.emit(AppEvent::LanguageChanged);
                cx.notify();
            });
            cx.run_until_parked();
            let reset = cx.debug_bounds("history-reset").unwrap();
            assert!(reset.right() < px(920.) && reset.bottom() < px(620.));
            assert!(cx.debug_bounds("history-row-1").is_some());
        }
    }

    b.ctrl.update(cx, |c, cx| {
        c.hosts[1].display_name = "Studio".into();
        c.history.rotate_right(1);
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("history-row-1").is_none());
    click(cx, "history-row-2");
    b.ctrl.update(cx, |c, cx| {
        assert_eq!(c.history.len(), 5);
        assert_eq!(c.dock_tab, DockTab::LiveLog);
        assert_eq!(c.log.key, Some(("b".into(), "shared".into())));
        assert!(c.log.pinned);
        c.dock_tab = DockTab::History;
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("history-row-1").is_none());
    choose(cx, "history-result", "up enter"); // No stopped jobs.
    assert!(cx.debug_bounds("history-empty").is_some());
    choose(cx, "history-result", "down enter"); // All results, still on b.
    assert!(cx.debug_bounds("history-empty").is_none());
    assert!(cx.debug_bounds("history-row-1").is_none());
    assert!(cx.debug_bounds("history-row-0").is_some());
    click(cx, "history-reset");
    assert!(cx.debug_bounds("history-reset").is_none());
    assert!(cx.debug_bounds("history-row-1").is_some());
    b.view.read_with(cx, |v, cx| {
        assert_eq!(v.machine_search.read(cx).value().as_ref(), "a");
        assert_eq!(v.controller.read(cx).selected_host, "b");
    });
}
