//! A long list that builds, lays out and paints only the rows in view.
use gpui_kit::*;
use std::{cell::Cell, rc::Rc};

/// Rows this far above and below the visible part are measured in advance.
const MARGIN: Pixels = px(200.);

/// The scroll position and the known row heights. Keep it in the view between frames.
pub(super) struct RowList {
    state: ListState,
    /// The assumed heights of a usual and a tall row that were never in view.
    heights: [Pixels; 2],
    /// The scroll distance of this frame. Opposite steps cancel out before the list stops at an end.
    wheel: Rc<Cell<Pixels>>,
    #[cfg(all(test, feature = "screenshots"))]
    pub(super) built: Rc<Cell<usize>>,
}

impl RowList {
    pub(super) fn new(heights: [Pixels; 2]) -> Self {
        Self {
            state: ListState::new(0, ListAlignment::Top, MARGIN),
            heights,
            wheel: Rc::default(),
            #[cfg(all(test, feature = "screenshots"))]
            built: Rc::default(),
        }
    }

    /// Other rows follow. Show them from the first one.
    pub(super) fn restart(&self) {
        self.state.reset(0);
        self.wheel.take();
    }

    /// The content of the rows may have changed, and their heights with it.
    pub(super) fn remeasure(&self) {
        self.state.remeasure_items(0..self.state.item_count());
    }

    pub(super) fn render(
        &self,
        count: usize,
        tall: &[usize],
        mut row: impl FnMut(usize, &mut Window, &mut App) -> AnyElement + 'static,
    ) -> Div {
        let state = self.state.clone();
        let wheel = self.wheel.take();
        // Stay at the same place, like a plain scroll area.
        let top = state.logical_scroll_top();
        let changed = state.item_count() != count;
        if changed {
            state.reset(count);
        }
        // The list forgets all heights when its width changes.
        if changed || !wheel.is_zero() && state.is_scrolled_to_end().is_none() {
            // A row in view keeps its real height.
            let mut guessed = tall.to_vec();
            guessed.retain(|&row| state.bounds_for_item(row).is_none());
            let _ = state.clone().with_uniform_item_height(self.heights[0]);
            for row in guessed {
                state.splice(row..row + 1, 1);
            }
            let _ = state.clone().with_uniform_item_height(self.heights[1]);
            state.scroll_to(top);
        }
        state.scroll_by(-wheel);
        #[cfg(all(test, feature = "screenshots"))]
        let built = self.built.clone();
        let rows = list(state.clone(), move |index, window, cx| {
            #[cfg(all(test, feature = "screenshots"))]
            built.set(built.get() + 1);
            row(index, window, cx)
        });
        // This area is in front of the list and takes its scroll events. The list has another
        // wheel speed, ignores a sideways swipe and stops at a row without a height.
        let wheel = self.wheel.clone();
        let area = div()
            .absolute()
            .inset_0()
            .on_scroll(move |event, window, cx| {
                cx.stop_propagation();
                let delta = event.delta.pixel_delta(window.line_height());
                let delta = if delta.y.is_zero() { delta.x } else { delta.y };
                wheel.set(wheel.get() + delta);
                window.refresh();
            });
        div().relative().child(rows.size_full()).child(area)
    }
}
