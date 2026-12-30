//! A long list that builds, lays out and paints only the rows in view.
use gpui_kit::*;
use std::cell::Cell;

/// Rows this far above and below the visible part are measured in advance.
const MARGIN: Pixels = px(200.);
/// GPUI moves a list by this much for one line of a mouse wheel.
const WHEEL_LINE: Pixels = px(20.);

/// The scroll position and the known row heights. Keep it in the view between frames.
pub(super) struct RowList {
    state: ListState,
    /// The assumed height of a row that was never in view. Prefer a high estimate:
    /// the list stops at its last row, but it cannot scroll past rows without a height.
    row: Pixels,
    width: Cell<Pixels>,
}

impl RowList {
    pub(super) fn new(row: Pixels) -> Self {
        Self {
            state: ListState::new(0, ListAlignment::Top, MARGIN),
            row,
            width: Cell::default(),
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
        row: impl FnMut(usize, &mut Window, &mut App) -> AnyElement + 'static,
    ) -> Div {
        let state = self.state.clone();
        let resized = {
            let width = state.viewport_bounds().size.width;
            self.width.replace(width) != width
        };
        let changed = state.item_count() != count;
        if changed {
            // Stay at the same place, like a plain scroll area.
            let top = state.logical_scroll_top();
            state.reset(count);
            state.scroll_to(top);
        }
        // The list forgets all heights when its width changes.
        if changed || resized {
            let _ = state.clone().with_uniform_item_height(self.row);
        }
        div()
            .on_scroll(move |event, window, _| {
                // A plain scroll area takes the line height of the window for a wheel line
                // and accepts a sideways swipe. The list has already moved by its own share.
                let wanted = event.delta.pixel_delta(window.line_height());
                let wanted = if wanted.y.is_zero() {
                    wanted.x
                } else {
                    wanted.y
                };
                let rest = event.delta.pixel_delta(WHEEL_LINE).y - wanted;
                if !rest.is_zero() {
                    state.scroll_by(rest);
                    window.refresh();
                }
            })
            .child(list(self.state.clone(), row).size_full())
    }
}
