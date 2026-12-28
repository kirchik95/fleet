use super::{Dashboard, MainWindowView};
use crate::actions::*;
use crate::assets::icons;
use crate::controller::{ActiveModal, DockTab, HostsTab};
use crate::theme::FleetTheme;
use crate::views::controls::{CARD_RADIUS, modal_backdrop, modal_card};
use crate::views::design;
use fleet_core::{L10n, Language};
use gpui_kit::component::input::{Input, InputEvent, InputState, MoveDown, MoveUp};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Command {
    Run,
    Tests,
    Find,
    Machines,
    Map,
    Queue,
    History,
    Refresh,
    AutoRefresh,
    Clean,
    AddMachine,
    Monitoring,
    Settings,
    Theme,
    Language,
}

struct Row {
    command: Command,
    label: &'static str,
    icon: &'static str,
    shortcut: &'static str,
}

// Keep the same search vocabulary when the user switches the interface language.
fn matches(query: &str, lang: Language, first_worker: bool, auto_refresh: bool) -> Vec<Row> {
    use Command::*;
    let query = query.to_lowercase();
    let mut rows = Vec::new();
    let mut add = |command, ru, en, icon, shortcut, aliases: &str| {
        if !query.is_empty() {
            let text = format!("{ru} {en} {shortcut} {aliases}").to_lowercase();
            if !query.split_whitespace().all(|word| text.contains(word)) {
                return;
            }
        }
        rows.push(Row {
            command,
            label: L10n::pick(lang, ru, en),
            icon,
            shortcut,
        });
    };
    if !first_worker {
        add(
            Run,
            "Новая задача…",
            "New task…",
            icons::PLUS,
            "⌘N",
            "запустить запуск run job",
        );
        add(
            Tests,
            "Параллельные тесты…",
            "Parallel tests…",
            icons::CHECK,
            "",
            "запуск run",
        );
        add(
            Find,
            "Найти машину",
            "Find machine",
            icons::SEARCH,
            "⌘F",
            "поиск search host worker",
        );
        add(
            Machines,
            "Список машин",
            "Machine list",
            icons::PANEL,
            "",
            "machines hosts workers",
        );
        add(Map, "Схема машин", "Machine map", icons::MAP, "", "карта");
        add(
            Queue,
            "Очередь задач",
            "Task queue",
            icons::AUTO_SPARK,
            "",
            "jobs",
        );
        add(
            History,
            "История задач",
            "Task history",
            icons::BACK,
            "",
            "jobs",
        );
    }
    add(
        Refresh,
        "Обновить сейчас",
        "Refresh now",
        icons::REFRESH,
        "⌘R",
        "опрос status",
    );
    if auto_refresh {
        add(
            AutoRefresh,
            "Приостановить автообновление",
            "Pause auto-refresh",
            icons::PULSE,
            "⌘P",
            "пауза",
        );
    } else {
        add(
            AutoRefresh,
            "Возобновить автообновление",
            "Resume auto-refresh",
            icons::PULSE,
            "⌘P",
            "включить",
        );
    }
    if !first_worker {
        add(
            Clean,
            "Очистка…",
            "Clean up…",
            icons::CLEAN,
            "⌘K",
            "очистить гигиена cleanup hygiene",
        );
    }
    add(
        AddMachine,
        "Добавить машину…",
        "Add machine…",
        icons::MACHINES,
        "",
        "host worker",
    );
    add(
        Monitoring,
        "Мониторинг…",
        "Monitoring…",
        icons::PULSE,
        "",
        "демон daemon",
    );
    add(
        Settings,
        "Настройки…",
        "Settings…",
        icons::SETTINGS,
        "⌘,",
        "управление машинами manage machines preferences",
    );
    add(
        Theme,
        "Сменить тему",
        "Switch theme",
        icons::THEME_SUN,
        "⌘T",
        "тема оформление appearance dark light",
    );
    add(
        Language,
        "Сменить язык",
        "Switch language",
        icons::EDIT,
        "⌘L",
        "русский english ru en",
    );
    rows
}

pub(super) struct Palette {
    query: Entity<InputState>,
    previous_focus: Option<FocusHandle>,
    selected: Option<Command>,
    scroll: ScrollHandle,
}

fn placeholder(lang: Language) -> &'static str {
    L10n::pick(lang, "Найти команду…", "Search commands…")
}

impl Palette {
    pub(super) fn new(
        lang: Language,
        window: &mut Window,
        cx: &mut Context<MainWindowView>,
    ) -> (Self, Subscription) {
        let query = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder(lang)));
        let subscription = cx.subscribe_in(
            &query,
            window,
            |view, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    view.palette.reset();
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => {
                    let rows = view.command_rows(cx);
                    if let Some(row) = rows.get(view.palette.index(&rows)) {
                        view.choose_command(row.command, window, cx);
                    }
                }
                _ => {}
            },
        );
        (
            Self {
                query,
                previous_focus: None,
                selected: None,
                scroll: ScrollHandle::new(),
            },
            subscription,
        )
    }

    pub(super) fn set_language(&self, lang: Language, window: &mut Window, cx: &mut App) {
        self.query.update(cx, |input, cx| {
            input.set_placeholder(placeholder(lang), window, cx)
        });
    }

    fn reset(&mut self) {
        self.selected = None;
        self.scroll.scroll_to_item(0);
    }

    fn index(&self, rows: &[Row]) -> usize {
        rows.iter()
            .position(|row| Some(row.command) == self.selected)
            .unwrap_or_default()
    }
}

impl MainWindowView {
    // The menu can open a different sheet while the palette has keyboard focus.
    pub(super) fn sync_palette_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let modal = &self.controller.read(cx).active_modal;
        let palette = &mut self.palette;
        if *modal == ActiveModal::CommandPalette {
            if palette.previous_focus.is_none() {
                palette.previous_focus = Some(
                    window
                        .focused(cx)
                        .unwrap_or_else(|| self.focus_handle.clone()),
                );
                palette.reset();
                palette
                    .query
                    .update(cx, |input, cx| input.set_value("", window, cx));
                window.focus(&palette.query.read(cx).focus_handle(cx), cx);
            }
        } else if let Some(previous) = palette.previous_focus.take()
            && palette.query.read(cx).focus_handle(cx).is_focused(window)
        {
            window.focus(
                if *modal == ActiveModal::None {
                    &previous
                } else {
                    &self.focus_handle
                },
                cx,
            );
        }
    }

    fn command_rows(&self, cx: &App) -> Vec<Row> {
        let ctrl = self.controller.read(cx);
        matches(
            &self.palette.query.read(cx).value(),
            ctrl.language,
            ctrl.needs_first_worker(),
            ctrl.auto_refresh,
        )
    }

    fn move_cursor(&mut self, up: bool, cx: &mut Context<Self>) {
        cx.stop_propagation();
        let rows = self.command_rows(cx);
        if rows.is_empty() {
            return;
        }
        let current = self.palette.index(&rows);
        let next = if up {
            current + rows.len() - 1
        } else {
            current + 1
        } % rows.len();
        self.palette.selected = Some(rows[next].command);
        self.palette.scroll.scroll_to_item(next);
        cx.notify();
    }

    fn choose_command(&mut self, command: Command, window: &mut Window, cx: &mut Context<Self>) {
        // A poll or a different menu action can invalidate a row before mouse-up.
        if self.controller.read(cx).active_modal != ActiveModal::CommandPalette
            || !self
                .command_rows(cx)
                .iter()
                .any(|row| row.command == command)
        {
            return;
        }
        self.palette.previous_focus = None;
        window.focus(&self.focus_handle, cx);
        self.controller.update(cx, |ctrl, cx| ctrl.close_modal(cx));
        match command {
            Command::Run => window.dispatch_action(Box::new(OpenRunTaskSheet), cx),
            Command::Find => window.dispatch_action(Box::new(FindMachine), cx),
            Command::Refresh => window.dispatch_action(Box::new(RefreshNow), cx),
            Command::AutoRefresh => window.dispatch_action(Box::new(ToggleAutoRefresh), cx),
            Command::Clean => window.dispatch_action(Box::new(OpenCleanSheet), cx),
            Command::Settings => window.dispatch_action(Box::new(OpenHostsSheet), cx),
            Command::Theme => window.dispatch_action(Box::new(CycleTheme), cx),
            Command::Language => window.dispatch_action(Box::new(ToggleLanguage), cx),
            Command::Machines => self.set_dashboard(Dashboard::Machines, cx),
            Command::Map => self.set_dashboard(Dashboard::Map, cx),
            Command::Queue => self.controller.update(cx, |c, cx| c.open_queue(cx)),
            Command::History => {
                self.set_dashboard(Dashboard::Machines, cx);
                self.controller
                    .update(cx, |c, cx| c.set_dock_tab(DockTab::History, cx));
            }
            Command::Tests => self.controller.update(cx, |c, cx| c.open_parallel(cx)),
            Command::Monitoring => self
                .controller
                .update(cx, |c, cx| c.open_hosts_modal(HostsTab::Monitoring, cx)),
            Command::AddMachine => self.controller.update(cx, |c, cx| {
                if c.needs_first_worker() {
                    c.open_first_worker(cx);
                } else {
                    c.open_hosts_modal(HostsTab::Add, cx);
                }
            }),
        }
    }

    pub(super) fn render_palette(
        &self,
        height: Pixels,
        t: &FleetTheme,
        cx: &Context<Self>,
    ) -> AnyElement {
        let lang = self.controller.read(cx).language;
        let rows = self.command_rows(cx);
        let index = self.palette.index(&rows);
        let count = rows.len();
        let search = div()
            .id("palette-search")
            .debug_selector(|| "palette-search".into())
            .flex()
            .items_center()
            .flex_shrink_0()
            .h(px(58.))
            .px(px(20.))
            .gap(px(12.))
            .border_b_1()
            .border_color(t.border)
            .child(
                svg()
                    .path(icons::SEARCH)
                    .size(px(19.))
                    .text_color(t.text_secondary),
            )
            .child(
                div().flex_1().min_w_0().child(
                    Input::new(&self.palette.query)
                        .aria_label(L10n::pick(lang, "Найти команду", "Search commands"))
                        .appearance(false)
                        .px_0()
                        .py_0()
                        .text_size(px(16.))
                        .line_height(px(22.)),
                ),
            )
            .child(
                div()
                    .id("palette-escape")
                    .role(Role::Button)
                    .aria_label(L10n::pick(lang, "Закрыть палитру", "Close command palette"))
                    .aria_keyshortcuts("Escape")
                    .cursor_pointer()
                    .child(key("Esc", t))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.controller.update(cx, |c, cx| c.close_modal(cx));
                    })),
            )
            .capture_action(cx.listener(|this, _: &MoveUp, _, cx| this.move_cursor(true, cx)))
            .capture_action(cx.listener(|this, _: &MoveDown, _, cx| this.move_cursor(false, cx)));

        let list = div()
            .id("palette-commands")
            .role(Role::ListBox)
            .aria_label(L10n::pick(lang, "Команды", "Commands"))
            .mx(px(8.))
            .my(px(8.))
            .max_h(px(400.))
            .overflow_y_scroll()
            .track_scroll(&self.palette.scroll)
            .when(count == 0, |list| {
                list.child(
                    div()
                        .id("palette-empty")
                        .debug_selector(|| "palette-empty".into())
                        .py(px(36.))
                        .flex()
                        .justify_center()
                        .child(design::hint(
                            L10n::pick(lang, "Команды не найдены", "No matching commands"),
                            t,
                        )),
                )
            })
            .children(rows.into_iter().enumerate().map(|(i, row)| {
                let active = i == index;
                let command = row.command;
                div()
                    .id(("command", command as usize))
                    .role(Role::ListBoxOption)
                    .aria_label(row.label)
                    .aria_selected(active)
                    .aria_position_in_set(i + 1)
                    .aria_size_of_set(count)
                    .when(!row.shortcut.is_empty(), |el| {
                        el.aria_keyshortcuts(row.shortcut)
                    })
                    .debug_selector(move || format!("command-{command:?}"))
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .h(px(40.))
                    .px(px(12.))
                    .rounded(px(design::RADIUS))
                    .cursor_pointer()
                    .when(active, |el| el.bg(t.amber.bg))
                    .when(!active, |el| el.hover(|s| s.bg(t.surface_hover)))
                    .child(svg().path(row.icon).size(px(16.)).text_color(if active {
                        t.amber.fg
                    } else {
                        t.text_secondary
                    }))
                    .child(
                        design::label(row.label, t)
                            .flex_1()
                            .when(active, |label| label.text_color(t.amber.fg)),
                    )
                    .when(!row.shortcut.is_empty(), |el| {
                        el.child(key(row.shortcut, t))
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.choose_command(command, window, cx)
                    }))
            }));
        let footer = design::footer(t)
            .px(px(20.))
            .py(px(11.))
            .bg(t.surface_subtle)
            .rounded_b(px(CARD_RADIUS - 1.))
            .child(
                div()
                    .flex()
                    .gap(px(8.))
                    .items_center()
                    .child(key("↑ ↓", t))
                    .child(design::hint(L10n::pick(lang, "Выбрать", "Select"), t).mr(px(10.)))
                    .child(key("↵", t))
                    .child(design::hint(L10n::pick(lang, "Выполнить", "Run"), t)),
            )
            .when(count > 0, |el| {
                el.child(design::hint(format!("{} / {count}", index + 1), t))
            });
        modal_backdrop("palette-backdrop", &self.controller, t)
            // Keep the search field still when the result list shrinks.
            .justify_start()
            .pt(((height - px(520.)) * 0.5).max(px(18.)))
            .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
            .child(
                modal_card("palette-card", 560., 540., t)
                    .child(search)
                    .child(list)
                    .child(footer),
            )
            .into_any_element()
    }
}

fn key(label: &'static str, t: &FleetTheme) -> Div {
    design::hint(label, t)
        .rounded(px(5.))
        .border_1()
        .border_color(t.border)
        .bg(t.surface)
        .px(px(6.))
        .py(px(1.))
}

#[cfg(test)]
mod tests {
    use super::{Command, Language, matches};

    #[test]
    fn search_combines_words_in_either_language_and_preserves_order() {
        for language in [Language::En, Language::Ru] {
            let find = |query| {
                matches(query, language, false, true)
                    .into_iter()
                    .map(|row| row.command)
                    .collect::<Vec<_>>()
            };
            assert_eq!(find("  заДАЧ  нов  "), [Command::Run]);
            assert_eq!(find("machine FIND"), [Command::Find]);
            assert_eq!(find("run"), [Command::Run, Command::Tests]);
            assert_eq!(find("⌘K"), [Command::Clean]);
            assert_eq!(find("  "), find(""));
            assert!(find("xyzzy").is_empty());
        }
    }

    #[test]
    fn commands_follow_onboarding_and_auto_refresh_state() {
        let first = matches("", Language::Ru, true, true);
        let contains = |command| first.iter().any(|row| row.command == command);
        assert!(contains(Command::AddMachine));
        assert!(contains(Command::Settings));
        for command in [
            Command::Run,
            Command::Tests,
            Command::Find,
            Command::Clean,
            Command::Queue,
        ] {
            assert!(!contains(command));
        }
        let row = &matches("pause", Language::Ru, false, true)[0];
        assert_eq!(row.command, Command::AutoRefresh);
        assert!(row.label.starts_with("Приостановить"));
        let row = &matches("возобновить", Language::En, false, false)[0];
        assert_eq!(row.command, Command::AutoRefresh);
        assert!(row.label.starts_with("Resume"));
    }
}
