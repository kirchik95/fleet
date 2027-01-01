//! A long list that builds, lays out and paints only the rows in view.
use gpui_kit::*;
#[cfg(all(test, feature = "screenshots"))]
use std::{cell::Cell, rc::Rc};

/// Rows this far above and below the visible part are measured in advance.
const MARGIN: Pixels = px(200.);

/// The scroll position and the known row heights. Keep it in the view between frames.
pub(super) struct RowList {
    state: ListState,
    /// The assumed height of a row that was never in view at the current width.
    row: Pixels,
    #[cfg(all(test, feature = "screenshots"))]
    pub(super) built: Rc<Cell<usize>>,
}

impl RowList {
    pub(super) fn new(row: Pixels) -> Self {
        Self {
            state: ListState::new(0, ListAlignment::Top, MARGIN),
            row,
            #[cfg(all(test, feature = "screenshots"))]
            built: Rc::default(),
        }
    }

    /// Other rows follow. Show them from the first one.
    pub(super) fn restart(&self) {
        self.state.reset(0);
    }

    /// The content of the rows may have changed, and their heights with it.
    pub(super) fn remeasure(&self) {
        self.state.remeasure_items(0..self.state.item_count());
    }

    pub(super) fn render(
        &self,
        count: usize,
        mut row: impl FnMut(usize, &mut Window, &mut App) -> AnyElement + 'static,
    ) -> Div {
        let state = self.state.clone();
        if state.item_count() != count {
            // Stay at the same place, like a plain scroll area.
            let top = state.logical_scroll_top();
            state.reset(count);
            state.scroll_to(top);
        }
        #[cfg(all(test, feature = "screenshots"))]
        let built = self.built.clone();
        let rows = list(state.clone(), move |index, window, cx| {
            #[cfg(all(test, feature = "screenshots"))]
            built.set(built.get() + 1);
            row(index, window, cx)
        });
        let assumed = self.row;
        // This area is in front of the list and takes its scroll events. The list has another
        // wheel speed, ignores a sideways swipe and stops at a row without a height.
        let wheel = div()
            .absolute()
            .inset_0()
            .on_scroll(move |event, window, cx| {
                cx.stop_propagation();
                let delta = event.delta.pixel_delta(window.line_height());
                let delta = if delta.y.is_zero() { delta.x } else { delta.y };
                if delta.is_zero() {
                    return;
                }
                // The list forgets all heights when its width changes.
                if state.is_scrolled_to_end().is_none() {
                    let _ = state.clone().with_uniform_item_height(assumed);
                }
                state.scroll_by(-delta);
                window.refresh();
            });
        div().relative().child(rows.size_full()).child(wheel)
    }
}
