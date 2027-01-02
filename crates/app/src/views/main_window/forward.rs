use super::MainWindowView;
use crate::theme::{FleetTheme, MONO_FONT};
use crate::views::design::{self, Action};
use fleet_core::L10n;
use gpui_kit::component::input::Input;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

fn port(text: &str) -> Option<u16> {
    let text = text.trim();
    if !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok().filter(|&n| n != 0)
}

impl MainWindowView {
    pub(super) fn submit_forward(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(port) = port(&self.service_port.read(cx).value()) {
            self.controller.update(cx, |ctrl, cx| {
                if let Some((host, job)) = ctrl.preview_target() {
                    let (host, job) = (host.to_owned(), job.to_owned());
                    ctrl.start_preview(&host, &job, port, cx);
                }
            });
        }
    }

    pub(super) fn render_forward(&self, theme: &FleetTheme, cx: &Context<Self>) -> Option<Div> {
        let ctrl = self.controller.read(cx);
        let lang = ctrl.language;
        let row = div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(10.))
            .px(px(26.))
            .py(px(5.));
        let owner = self.controller.clone();
        if let Some(preview) = &ctrl.forward {
            let address = preview.url();
            let generation = preview.id();
            let reopen = owner.clone();
            let details = format!("{}:{} · {}", preview.host, preview.port, preview.job);
            return Some(
                row.child(div().size(px(8.)).rounded_full().bg(if address.is_some() {
                    theme.green.fg
                } else {
                    theme.amber.bar
                }))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(design::label(
                            if address.is_some() {
                                L10n::pick(lang, "SSH-туннель открыт", "SSH tunnel open")
                            } else {
                                L10n::pick(lang, "Открываем SSH-туннель…", "Opening SSH tunnel…")
                            },
                            theme,
                        ))
                        .child(design::hint(details, theme).truncate())
                        .when(address.is_some(), |el| {
                            el.child(design::hint(
                                L10n::pick(
                                    lang,
                                    "Сервис может ещё не отвечать.",
                                    "The service may not be ready yet.",
                                ),
                                theme,
                            ))
                        }),
                )
                .when_some(address, |el, url| {
                    el.child(
                        design::button("preview-url", Action::Secondary, theme)
                            .h(px(32.))
                            .font_family(MONO_FONT)
                            .text_size(px(12.))
                            .child(url)
                            .on_click(move |_, _, cx| {
                                if let Some(current) = &reopen.read(cx).forward
                                    && current.id() == generation
                                    && let Some(url) = current.url()
                                {
                                    cx.open_url(&url);
                                }
                            }),
                    )
                })
                .child(
                    design::button("close-tunnel", Action::Secondary, theme)
                        .h(px(32.))
                        .child(L10n::pick(lang, "Закрыть туннель", "Close tunnel"))
                        .on_click(move |_, _, cx| {
                            owner.update(cx, |ctrl, cx| {
                                if ctrl.forward.as_ref().is_some_and(|p| p.id() == generation) {
                                    ctrl.forward = None;
                                    cx.notify();
                                }
                            })
                        }),
                ),
            );
        }
        let (host, job) = ctrl.preview_target()?;
        let (host, job) = (host.to_owned(), job.to_owned());
        let value = self.service_port.read(cx).value();
        let valid = port(&value);
        let invalid = !value.is_empty() && valid.is_none();
        Some(
            row.child(design::hint(
                L10n::pick(lang, "Порт сервиса", "Service port"),
                theme,
            ))
            .child(
                div()
                    .w(px(90.))
                    .h(px(32.))
                    .flex()
                    .items_center()
                    .px(px(9.))
                    .rounded(px(7.))
                    .bg(theme.surface_subtle)
                    .border_1()
                    .border_color(if invalid {
                        theme.orange.fg
                    } else {
                        design::control_edge(theme)
                    })
                    .child(
                        div().flex_1().min_w_0().child(
                            Input::new(&self.service_port)
                                .appearance(false)
                                .px_0()
                                .py_0()
                                .text_size(px(13.))
                                .line_height(px(16.)),
                        ),
                    ),
            )
            .child(
                design::button(
                    format!("open-preview-{host}/{job}"),
                    if valid.is_some() {
                        Action::Secondary
                    } else {
                        Action::Disabled
                    },
                    theme,
                )
                .h(px(32.))
                .child(L10n::pick(lang, "Открыть в браузере", "Open in browser"))
                .when_some(valid, |button, port| {
                    button.on_click(move |_, _, cx| {
                        owner.update(cx, |ctrl, cx| ctrl.start_preview(&host, &job, port, cx))
                    })
                }),
            )
            .when(invalid, |el| {
                el.child(design::hint("1–65535", theme).text_color(theme.orange.fg))
            }),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::port;
    #[test]
    fn port_input_requires_a_number() {
        assert_eq!(port(" 80 "), Some(80));
        assert_eq!(port("65535"), Some(65535));
        for text in ["", "0", "65536", "127.0.0.1:8000", "+42", "1.5"] {
            assert_eq!(port(text), None);
        }
    }
}
