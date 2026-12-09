//! Frozen presentation while DECSET 2026 is active.
//!
//! Live grid, cursor, graphemes, and images keep updating. `snapshot_viewport`
//! republishes the captured pre-sync view until release (end / deadline /
//! resize / EOF). Repeated begins do not recapture.

use crate::FrameSnapshot;

#[derive(Default)]
pub(crate) struct SyncPresentation {
    held: Option<FrameSnapshot>,
}

impl SyncPresentation {
    pub(crate) fn begin(&mut self, capture: impl FnOnce() -> FrameSnapshot) {
        if self.held.is_none() {
            self.held = Some(capture());
        }
    }

    pub(crate) fn end(&mut self) {
        self.held = None;
    }

    pub(crate) fn is_held(&self) -> bool {
        self.held.is_some()
    }

    pub(crate) fn overlay(&self, dest: &mut FrameSnapshot) -> bool {
        let Some(held) = &self.held else {
            return false;
        };
        dest.cols = held.cols;
        dest.rows = held.rows;
        dest.cursor = held.cursor;
        dest.cells.clone_from(&held.cells);
        dest.graphemes.clone_from(&held.graphemes);
        dest.underline_colors.clone_from(&held.underline_colors);
        dest.wrapped_rows.clone_from(&held.wrapped_rows);
        dest.images.clone_from(&held.images);
        dest.title.clone_from(&held.title);
        dest.scrollback_len = held.scrollback_len;
        dest.scroll_offset = held.scroll_offset;
        dest.alt_screen = held.alt_screen;
        dest.colors = held.colors.clone();
        dest.selection = held.selection;
        dest.block_views.clone_from(&held.block_views);
        dest.command_running = held.command_running;
        dest.hyperlinks.clone_from(&held.hyperlinks);
        true
    }
}
