//! Layers of the map screen that keep their last drawing while the markers move.
//!
//! GPUI renders a notified view and every view around it. The markers move 24 times a
//! second, so the parts of the screen around them are views of their own:
//!
//! ```text
//! MainWindowView -> title bar
//!                -> map: heading, links, Markers, machines, zoom buttons
//!                -> list of running jobs
//! ```
//!
//! A step of the markers notifies only `Markers`. Any other change notifies the main view,
//! one layer or the whole window. Then the layers draw the current state.
use super::*;

#[derive(Clone, Copy)]
pub(in crate::views::main_window) enum Part {
    Titlebar,
    Heading,
    Links,
    Machines,
    Zoom,
    Activity,
}

impl Part {
    const ALL: [Self; 6] = [
        Self::Titlebar,
        Self::Heading,
        Self::Links,
        Self::Machines,
        Self::Zoom,
        Self::Activity,
    ];

    /// GPUI does not measure a view that can keep its drawing. The size is set here. Each
    /// layer starts at a whole pixel, because GPUI rounds positions from its corner.
    fn place(self, window: &Window) -> StyleRefinement {
        let style = StyleRefinement::default();
        match self {
            Self::Titlebar => style.w_full().h(px(60.)).flex_shrink_0(),
            Self::Heading => {
                let compact = compact(window.viewport_size());
                style
                    .w_full()
                    .h(px(if compact { 60. } else { 76. }))
                    .flex_shrink_0()
            }
            Self::Links | Self::Machines => style.absolute().size_full(),
            Self::Zoom => style
                .absolute()
                .left_0()
                .right_0()
                .bottom(px(12.))
                .h(px(30.)),
            Self::Activity => style.flex_1().min_w_0().h_full(),
        }
    }
}

struct Layer {
    view: WeakEntity<MainWindowView>,
    part: Part,
    #[cfg(all(test, feature = "screenshots"))]
    draws: usize,
}

impl Render for Layer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(all(test, feature = "screenshots"))]
        {
            self.draws += 1;
        }
        let part = self.part;
        let content = self.view.update(cx, |view, cx| view.draw(part, window, cx));
        div().size_full().children(content.ok())
    }
}

pub(in crate::views::main_window) struct Layers {
    parts: [Entity<Layer>; Part::ALL.len()],
    pub(super) markers: Entity<flow::Markers>,
}

impl Layers {
    pub(in crate::views::main_window) fn new(cx: &mut Context<MainWindowView>) -> Self {
        let view = cx.weak_entity();
        Self {
            markers: cx.new(|_| flow::Markers::new(view.clone())),
            parts: Part::ALL.map(|part| {
                let view = view.clone();
                cx.new(|_| Layer {
                    view,
                    part,
                    #[cfg(all(test, feature = "screenshots"))]
                    draws: 0,
                })
            }),
        }
    }

    /// Call this after each change of the state that a layer shows.
    pub(in crate::views::main_window) fn refresh(&self, cx: &mut App) {
        for layer in &self.parts {
            layer.update(cx, |_, cx| cx.notify());
        }
        self.markers.update(cx, |_, cx| cx.notify());
    }

    pub(in crate::views::main_window) fn show(&self, part: Part, window: &Window) -> AnyElement {
        let layer = self.parts[part as usize].clone();
        let place = part.place(window);
        // A kept drawing has no accessibility nodes. Only the title bar has roles.
        if matches!(part, Part::Titlebar) && window.is_a11y_active() {
            let mut place_only = div();
            *place_only.style() = place;
            return place_only.child(layer).into_any_element();
        }
        layer.cached(place).into_any_element()
    }

    pub(super) fn show_markers(&self) -> impl IntoElement {
        let cover = StyleRefinement::default().absolute().size_full();
        self.markers.clone().cached(cover)
    }

    /// How often the layers and the markers were drawn.
    #[cfg(all(test, feature = "screenshots"))]
    pub(in crate::views::main_window) fn draws(&self, cx: &App) -> (Vec<usize>, usize) {
        let layers = self.parts.iter().map(|layer| layer.read(cx).draws);
        (layers.collect(), self.markers.read(cx).draws)
    }
}
