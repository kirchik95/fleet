use super::{FlowPath, Links, MainWindowView, Position, centred, stage};
use crate::controller::activity::{Flow, SIGNAL_TIME};
use crate::theme::{FleetTheme, StatePalette};
use fleet_core::{L10n, Language, cli::JobIssue};
use gpui_kit::*;
use std::rc::Rc;
use std::time::Instant;

impl Flow {
    pub(super) fn label(self, lang: Language) -> &'static str {
        let (ru, en) = match self {
            Self::Selecting => ("Выбор машины", "Selecting worker"),
            Self::Submitting => ("Запрос запуска", "Submitting"),
            Self::Syncing => ("Передача", "Syncing"),
            Self::Starting => ("Запуск", "Starting"),
            Self::Started(_) => ("Запущено", "Started"),
            Self::Running => ("В работе", "Running"),
            Self::Downloading => ("Загрузка", "Downloading"),
            Self::Result(_, None) => ("Готово", "Completed"),
            Self::Result(_, Some(JobIssue::Stopped)) => ("Остановлено", "Stopped"),
            Self::Result(_, Some(_)) => ("Ошибка", "Failed"),
        };
        L10n::pick(lang, ru, en)
    }

    pub(super) fn palette(self, theme: &FleetTheme) -> StatePalette {
        match self {
            Self::Running => theme.amber,
            Self::Result(_, Some(_)) => theme.orange,
            Self::Result(_, None) => theme.green,
            _ => theme.blue,
        }
    }

    pub(super) fn priority(self) -> u8 {
        match self {
            Self::Running => 1,
            Self::Starting | Self::Started(_) => 2,
            Self::Result(_, _) => 3,
            _ => 4,
        }
    }

    pub(super) fn inbound(self) -> bool {
        matches!(self, Self::Result(_, _) | Self::Downloading)
    }

    fn progress(self, cycle: f32, now: Instant) -> f32 {
        let t = self.elapsed(now).map_or(cycle, |elapsed| {
            (elapsed.as_secs_f32() / SIGNAL_TIME.as_secs_f32()).min(1.)
        });
        if self.inbound() { 1. - t } else { t }
    }
}

/// Keep the same speed on either side of the hub. Its icon hides the junction.
fn position(trunk: &FlowPath, route: &FlowPath, t: f32) -> Position {
    let distance = t * (trunk.length + route.length);
    if distance <= trunk.length {
        trunk.at(distance / trunk.length)
    } else {
        route.at((distance - trunk.length) / route.length)
    }
}

/// The markers of the map between two changes of its state.
pub(super) struct Signals {
    trunk: FlowPath,
    signals: Vec<Signal>,
    /// The number of workers sets the size of the stage.
    count: usize,
    scale: f32,
    surface: Hsla,
}

impl Signals {
    pub(super) fn new(links: &Links, scale: f32, theme: &FleetTheme) -> Self {
        let mut signals = links
            .workers
            .iter()
            .filter_map(|link| Some(Signal::new(link.step?, Some(&link.route), theme)))
            .collect::<Vec<_>>();
        if let Some(step @ (Flow::Selecting | Flow::Submitting)) = links.local {
            signals.push(Signal::new(step, None, theme));
        }
        Self {
            trunk: FlowPath::new(&links.cable),
            signals,
            count: links.workers.len(),
            scale,
            surface: theme.surface,
        }
    }

    fn markers(&self, phase: f32) -> impl Iterator<Item = Div> {
        let now = Instant::now();
        self.signals.iter().enumerate().map(move |(i, signal)| {
            let t = (phase + i as f32 * 0.19).fract();
            signal.marker(&self.trunk, t, now, self.scale, self.surface)
        })
    }

    /// The map changes at the end of a short signal, although no data arrives then.
    fn first_end(&self) -> Option<std::time::Duration> {
        let now = Instant::now();
        let ages = self.signals.iter().filter_map(|s| s.step.elapsed(now));
        ages.map(|age| SIGNAL_TIME.saturating_sub(age)).min()
    }
}

/// Only this view renders for a step of the animation. See [`super::layers`].
pub(super) struct Markers {
    view: WeakEntity<MainWindowView>,
    signals: Option<Rc<Signals>>,
    end: Option<Task<()>>,
    #[cfg(all(test, feature = "screenshots"))]
    pub(super) draws: usize,
}

impl Markers {
    pub(super) fn new(view: WeakEntity<MainWindowView>) -> Self {
        Self {
            view,
            signals: None,
            end: None,
            #[cfg(all(test, feature = "screenshots"))]
            draws: 0,
        }
    }

    pub(super) fn set(&mut self, signals: Option<Signals>, cx: &mut Context<Self>) {
        let end = signals.as_ref().and_then(Signals::first_end);
        self.end = end.map(|time| {
            let view = self.view.clone();
            cx.spawn(async move |_, cx| {
                cx.background_executor().timer(time).await;
                let _ = view.update(cx, |_, cx| cx.notify());
            })
        });
        self.signals = signals.map(Rc::new);
    }
}

impl Render for Markers {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        #[cfg(all(test, feature = "screenshots"))]
        {
            self.draws += 1;
        }
        // Share a single clock and frame budget across all active routes.
        div()
            .size_full()
            .children(self.signals.clone().map(|signals| {
                let layer = div().absolute().size_full();
                centred(
                    stage(signals.count, signals.scale).child(layer.with_animation(
                        "map-flow",
                        Animation::new(SIGNAL_TIME).repeat().with_max_fps(24.),
                        move |layer, phase| layer.children(signals.markers(phase)),
                    )),
                )
            }))
    }
}

struct Signal {
    step: Flow,
    route: Option<FlowPath>,
    color: Hsla,
}

impl Signal {
    fn new(step: Flow, route: Option<&[Position]>, theme: &FleetTheme) -> Self {
        Self {
            step,
            route: route.map(FlowPath::new),
            color: step.palette(theme).bar,
        }
    }

    fn marker(&self, trunk: &FlowPath, cycle: f32, now: Instant, scale: f32, surface: Hsla) -> Div {
        let pulse = (1. - (cycle * std::f32::consts::TAU).cos()) / 2.;
        let ((x, y), radius, opacity) = match &self.route {
            // No assigned worker yet. Pulse on the local link only.
            None => (trunk.at(0.52), 7. + 5. * pulse, 1.),
            // Running is local to the worker. Do not imply a continuous upload.
            Some(route) if self.step == Flow::Running => (route.at(1.), 7. + 5. * pulse, 1.),
            Some(route) => {
                let t = self.step.progress(cycle, now);
                (position(trunk, route, t), 9., (t.min(1. - t) * 8.).min(1.))
            }
        };
        div()
            .absolute()
            .left(px(x * scale - radius))
            .top(px(y * scale - radius))
            .size(px(2. * radius))
            .rounded_full()
            .bg(self.color.opacity(0.2))
            .opacity(opacity)
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .size(px(9.))
                    .rounded_full()
                    .bg(self.color)
                    .border_1()
                    .border_color(surface),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{Flow, FlowPath, Instant, SIGNAL_TIME, position};
    use crate::theme::FleetTheme;
    use fleet_core::{Language, cli::JobIssue};

    #[test]
    fn confirmed_results_travel_to_the_laptop_once_regardless_of_the_loop_clock() {
        let trunk = FlowPath::new(&[(0., 0.), (25., 0.)]);
        let route = FlowPath::new(&[(25., 0.), (100., 0.)]);
        let now = Instant::now();
        let at = |step: Flow, age| position(&trunk, &route, step.progress(0.3, now + age));
        let result = Flow::Result(now, None);
        assert_eq!(at(result, SIGNAL_TIME / 4), (75., 0.));
        assert_eq!(at(result, SIGNAL_TIME * 2), (0., 0.));
        assert_eq!(at(Flow::Started(now), SIGNAL_TIME / 4), (25., 0.));
        assert!(Flow::Downloading.inbound());
        assert!(!Flow::Syncing.inbound());
    }

    #[test]
    fn captions_and_theme_colours_distinguish_success_stop_and_failure() {
        let now = Instant::now();
        let success = Flow::Result(now, None);
        let failure = Flow::Result(now, Some(JobIssue::Command));
        let stopped = Flow::Result(now, Some(JobIssue::Stopped));
        for theme in [FleetTheme::light(), FleetTheme::dark()] {
            assert_ne!(success.palette(&theme).bar, failure.palette(&theme).bar);
            assert_ne!(
                Flow::Starting.palette(&theme).bar,
                Flow::Running.palette(&theme).bar
            );
        }
        for lang in [Language::En, Language::Ru] {
            assert_ne!(success.label(lang), stopped.label(lang));
            assert_ne!(stopped.label(lang), failure.label(lang));
            assert_ne!(Flow::Syncing.label(lang), Flow::Downloading.label(lang));
        }
    }
}
