//! Scrollback scrolling, resize and reflow-adjacent grid movement.

use super::*;

impl Scrollback {
    pub(super) fn save_cursor(&mut self) {
        let snap = SavedCursor {
            cursor: self.cursor,
            pen: self.pen,
            wrap_pending: self.wrap_pending,
            origin: self.origin,
            charset: *self.charset(),
            protected_write: self.protected_write,
        };
        if self.in_alt {
            self.saved_alt = snap;
        } else {
            self.saved_primary = snap;
        }
    }

    pub(super) fn restore_cursor(&mut self) {
        let snap = if self.in_alt {
            self.saved_alt
        } else {
            self.saved_primary
        };
        self.pen = snap.pen;
        self.origin = snap.origin;
        self.wrap_pending = snap.wrap_pending;
        self.protected_write = snap.protected_write;
        self.cursor = snap.cursor;
        *self.charset_mut() = snap.charset;
        self.clamp_cursor();
    }

    pub(super) fn index_down(&mut self) {
        let in_h = self.cursor.col >= self.scroll_left && self.cursor.col <= self.scroll_right;
        if self.cursor.row == self.scroll_bottom && in_h {
            self.scroll_up_region(1);
        } else if self.cursor.row + 1 < self.rows {
            self.cursor.row += 1;
        }
    }

    pub(super) fn reverse_index(&mut self) {
        let in_h = self.cursor.col >= self.scroll_left && self.cursor.col <= self.scroll_right;
        if self.cursor.row == self.scroll_top && in_h {
            self.scroll_down_region(1);
        } else if self.cursor.row > 0 {
            self.cursor.row -= 1;
        }
    }

    pub(super) fn scroll_up_region(&mut self, n: u16) {
        if self.margins_partial() {
            self.scroll_cols_vertical(n, true);
            return;
        }
        if self.in_alt {
            self.graphics
                .scroll_alt(self.scroll_top, self.scroll_bottom, -i32::from(n));
        }
        let n = n.max(1) as usize;
        let top = self.scroll_top as usize;
        let bot = self.scroll_bottom as usize;
        let cols = self.cols as usize;
        let blank = self.pen.cell_space();
        let full_primary =
            !self.in_alt && top == 0 && bot + 1 == self.rows as usize && !self.screen.is_empty();
        if full_primary {
            for _ in 0..n {
                let followed_cursor = self.view_offset == self.reflow_tail.len() as u32;
                // Reflow can retain real rows below an early cursor. Scrolling
                // exposes those rows instead of inserting a hard blank before them.
                // Popping the tail and pushing the outgoing screen row leave
                // history+tail unchanged, so a non-following view_offset must
                // stay put (saturating_sub then retain +1 walks offset 0).
                let (fresh, consumed_tail) = if let Some(row) = self.reflow_tail.pop_front() {
                    if followed_cursor {
                        self.view_offset = self.reflow_tail.len() as u32;
                    }
                    (row, true)
                } else {
                    self.shift_tail_anchors();
                    (self.alloc_row(cols, blank), false)
                };
                let i = self.ring;
                let old = std::mem::replace(&mut self.screen[i], fresh);
                if consumed_tail {
                    self.commit_history_row(old);
                } else {
                    self.push_history_row(old);
                }
                while self.history.len() + self.reflow_tail.len() > self.scrollback_limit {
                    if self.history.evict_front() {
                        self.discard_history_anchor();
                    } else {
                        break;
                    }
                }
                self.ring = (self.ring + 1) % self.screen.len();
            }
            self.mark_full_dirty();
            return;
        }
        self.normalize_primary();
        let in_alt = self.in_alt;
        for _ in 0..n {
            let row = {
                let grid = if in_alt {
                    &mut self.alt
                } else {
                    &mut self.screen
                };
                if top > bot || top >= grid.len() {
                    return;
                }
                grid.remove(top)
            };
            if !in_alt && top == 0 {
                self.shift_tail_anchors();
                self.push_history_row(row);
                while self.history.len() + self.reflow_tail.len() > self.scrollback_limit {
                    if self.history.evict_front() {
                        self.discard_history_anchor();
                    } else {
                        break;
                    }
                }
            } else {
                self.recycle(row);
            }
            let fresh = self.alloc_row(cols, blank);
            let grid = if in_alt {
                &mut self.alt
            } else {
                &mut self.screen
            };
            let insert_at = bot.min(grid.len());
            if insert_at >= grid.len() {
                grid.push(fresh);
            } else {
                grid.insert(insert_at, fresh);
            }
        }
        self.mark_full_dirty();
    }

    pub(super) fn scroll_down_region(&mut self, n: u16) {
        if self.margins_partial() {
            self.scroll_cols_vertical(n, false);
            return;
        }
        if self.in_alt {
            self.graphics
                .scroll_alt(self.scroll_top, self.scroll_bottom, i32::from(n));
        }
        self.normalize_primary();
        let n = n.max(1) as usize;
        let top = self.scroll_top as usize;
        let bot = self.scroll_bottom as usize;
        let cols = self.cols as usize;
        let blank = self.pen.cell_space();
        for _ in 0..n {
            let grid = self.grid_mut();
            if bot < grid.len() {
                let dropped = grid.remove(bot);
                self.recycle(dropped);
            }
            let fresh = self.alloc_row(cols, blank);
            let grid = self.grid_mut();
            let at = top.min(grid.len());
            grid.insert(at, fresh);
        }
        self.mark_full_dirty();
    }

    /// Partial-width vertical scroll: move only `[scroll_left..=scroll_right]`.
    /// Never archives whole rows into history (Ghostty scrollUp with margins).
    pub(super) fn scroll_cols_vertical(&mut self, n: u16, up: bool) {
        self.normalize_primary();
        let n = n.max(1) as usize;
        let top = self.scroll_top as usize;
        let bot = self.scroll_bottom as usize;
        let left = self.scroll_left as usize;
        let end = (self.scroll_right as usize).saturating_add(1);
        let blank = self.pen.cell_space();
        if top > bot || left >= end {
            return;
        }
        for _ in 0..n {
            let grid = self.grid_mut();
            if bot >= grid.len() {
                return;
            }
            if up {
                for r in top..bot {
                    let (lo, hi) = grid.split_at_mut(r + 1);
                    lo[r].clear_wide_edges(left, end, blank);
                    hi[0].clear_wide_edges(left, end, blank);
                    lo[r].copy_col_range_from(&hi[0], left, end);
                    lo[r].repair_wide(blank);
                }
                if let Some(row) = grid.get_mut(bot) {
                    row.clear_wide_edges(left, end, blank);
                    row.clear_col_range(left, end, blank);
                    row.repair_wide(blank);
                }
            } else {
                for r in (top + 1..=bot).rev() {
                    let (lo, hi) = grid.split_at_mut(r);
                    hi[0].clear_wide_edges(left, end, blank);
                    lo[r - 1].clear_wide_edges(left, end, blank);
                    hi[0].copy_col_range_from(&lo[r - 1], left, end);
                    hi[0].repair_wide(blank);
                }
                if let Some(row) = grid.get_mut(top) {
                    row.clear_wide_edges(left, end, blank);
                    row.clear_col_range(left, end, blank);
                    row.repair_wide(blank);
                }
            }
        }
        self.mark_full_dirty();
    }

    pub(super) fn carriage_return(&mut self) {
        // Ghostty carriageReturn: origin → left; else if at/after left → left; else 0.
        self.cursor.col = if self.origin || self.cursor.col >= self.scroll_left {
            self.scroll_left
        } else {
            0
        };
        self.wrap_pending = false;
    }

    pub(super) fn line_feed(&mut self) {
        if let Some(row) = self.vis_row_mut(self.cursor.row as usize) {
            row.wrapped = false;
        }
        self.wrap_pending = false;
        self.index_down();
    }

    pub(super) fn soft_wrap(&mut self) {
        // Ghostty printWrap: only mark soft-wrap when leaving the physical last column.
        if self.cursor.col + 1 >= self.cols
            && let Some(row) = self.vis_row_mut(self.cursor.row as usize)
        {
            row.wrapped = true;
        }
        self.cursor.col = self.scroll_left;
        self.wrap_pending = false;
        self.index_down();
    }

    pub(super) fn screen_row(&self, row: usize) -> Option<&Row> {
        if self.in_alt {
            self.alt.get(row)
        } else {
            self.screen.get(self.primary_index(row))
        }
    }

    /// Screen/tail row by absolute logical index (>= history.len()).
    pub(super) fn tail_row(&self, abs: u32) -> Option<&Row> {
        if self.in_alt {
            return self.alt.get(abs as usize);
        }
        let n = self.history.len_u32();
        if abs < n || abs >= n + self.screen.len() as u32 + self.reflow_tail.len() as u32 {
            return None;
        }
        let local = (abs - n) as usize;
        if local < self.screen.len() {
            self.screen.get(self.primary_index(local))
        } else {
            self.reflow_tail.get(local - self.screen.len())
        }
    }

    /// Visit every logical row in order (history, visible screen, reflow
    /// tail) with its absolute logical index. History decoding is chunk-wise
    /// and bounded; alternate screen excludes history and the tail.
    /// Visit only logical rows in `[start, end)`. History seeks directly to
    /// the overlapping chunks (resident-only ranges never touch the store)
    /// and resident rows are visited in place.
    pub(super) fn for_each_logical_row_range(
        &self,
        start: u32,
        end: u32,
        f: &mut dyn FnMut(u32, &Row),
    ) {
        if end <= start {
            return;
        }
        let hist_len = if self.in_alt {
            0
        } else {
            self.history.len_u32()
        };
        if !self.in_alt && start < hist_len {
            let e = end.min(hist_len);
            self.history.with_range(start, e, f);
        }
        let screen_start = hist_len;
        let screen_end = screen_start + self.rows as u32;
        let mut abs = start.max(screen_start);
        let se = end.min(screen_end);
        while abs < se {
            let r = (abs - screen_start) as usize;
            if let Some(row) = self.screen_row(r) {
                f(abs, row);
            }
            abs += 1;
        }
        if !self.in_alt && end > screen_end {
            let tail_len = self.reflow_tail.len() as u32;
            let mut abs = start.max(screen_end);
            let te = end.min(screen_end + tail_len);
            while abs < te {
                let i = (abs - screen_end) as usize;
                if let Some(row) = self.reflow_tail.get(i) {
                    f(abs, row);
                }
                abs += 1;
            }
        }
    }

    pub(super) fn for_each_logical_row(&self, f: &mut dyn FnMut(u32, &Row)) {
        let mut next = 0u32;
        if !self.in_alt {
            let hist_len = self.history.len_u32();
            let mut idx = 0u32;
            self.history.with_range(0, hist_len, &mut |_, row| {
                f(idx, row);
                idx += 1;
            });
            next = hist_len;
        }
        for r in 0..self.rows as usize {
            if let Some(row) = self.screen_row(r) {
                f(next + r as u32, row);
            }
        }
        next += self.rows as u32;
        if !self.in_alt {
            for (i, row) in self.reflow_tail.iter().enumerate() {
                f(next + i as u32, row);
            }
        }
    }

    /// Primary buffer only: history, then live primary screen, then reflow tail.
    /// Ignores alt-screen contents and the current scroll offset.
    pub(super) fn visit_primary_rows(&self, start: u32, end: u32, f: &mut dyn FnMut(&Row)) {
        if end <= start {
            return;
        }
        let hist = self.history.len_u32();
        if start < hist {
            self.history
                .with_range(start, end.min(hist), &mut |_, row| f(row));
        }
        let screen_start = hist;
        let screen_end = hist + self.screen.len() as u32;
        let mut abs = start.max(screen_start);
        let se = end.min(screen_end);
        while abs < se {
            let local = (abs - screen_start) as usize;
            if let Some(row) = self.screen.get(self.primary_index(local)) {
                f(row);
            }
            abs += 1;
        }
        let tail_start = screen_end;
        let tail_end = tail_start + self.reflow_tail.len() as u32;
        let mut abs = start.max(tail_start);
        let te = end.min(tail_end);
        while abs < te {
            let i = (abs - tail_start) as usize;
            if let Some(row) = self.reflow_tail.get(i) {
                f(row);
            }
            abs += 1;
        }
    }

    pub(super) fn primary_tail_lines(
        &self,
        offset_from_tail: usize,
        max_lines: usize,
        max_bytes: usize,
    ) -> TailLines {
        let total = self.history.len() + self.screen.len() + self.reflow_tail.len();
        let end = total.saturating_sub(offset_from_tail);
        self.primary_lines_before(total, end, max_lines, max_bytes)
    }

    /// End of the rows a stopped checkpoint saves: the primary buffer minus
    /// trailing blank, unwrapped rows at or below the primary cursor row.
    /// Anchored on the cursor, not the viewport height, so it holds after a
    /// resize moves saved rows between history and screen. Only screen and
    /// reflow-tail rows are inspected; history rows lie above the cursor.
    pub(super) fn primary_checkpoint_end(&self) -> usize {
        let cursor = if self.in_alt {
            self.main_cursor
        } else {
            self.cursor
        };
        let cursor_abs = self.history.len() + usize::from(cursor.row);
        let mut end = self.history.len() + self.screen.len() + self.reflow_tail.len();
        while end > cursor_abs {
            let mut padding = false;
            self.visit_primary_rows(end as u32 - 1, end as u32, &mut |row| {
                padding = row.used == 0 && !row.wrapped;
            });
            if !padding {
                break;
            }
            end -= 1;
        }
        end
    }

    /// Up to `max_lines` primary rows ending before `end`, oldest first,
    /// within `max_bytes`; `total_lines` is reported as given.
    pub(super) fn primary_lines_before(
        &self,
        total_lines: usize,
        end: usize,
        max_lines: usize,
        max_bytes: usize,
    ) -> TailLines {
        if end == 0 || max_lines == 0 {
            return TailLines {
                total_lines,
                lines: Vec::new(),
                truncated: false,
            };
        }
        let start = end.saturating_sub(max_lines);
        let mut collected = Vec::new();
        self.visit_primary_rows(start as u32, end as u32, &mut |row| {
            collected.push(HistoryLine {
                text: row.text(0..row.used),
                wrapped: row.wrapped,
            });
        });
        let (lines, truncated) = cap_history_bytes(collected, max_bytes);
        TailLines {
            total_lines,
            lines,
            truncated,
        }
    }

    pub(super) fn view_start(&self) -> u32 {
        if self.in_alt {
            0
        } else {
            ((self.history.len() + self.reflow_tail.len()) as u32).saturating_sub(self.view_offset)
        }
    }

    pub(super) fn selection_viewport(&self) -> Option<SelectionRange> {
        let (a, b) = self.selection?;
        let top = self.view_start();
        let bottom = top + u32::from(self.rows);
        if b.row < top || a.row >= bottom {
            return None;
        }
        Some(SelectionRange {
            start_row: a.row.saturating_sub(top) as u16,
            start_col: if a.row < top { 0 } else { a.col },
            end_row: b.row.saturating_sub(top).min(u32::from(self.rows - 1)) as u16,
            end_col: if b.row >= bottom {
                self.cols - 1
            } else {
                b.col
            },
        })
    }

    pub(super) fn discard_history_anchor(&mut self) {
        self.discard_history_anchors(1);
    }

    /// Shift every history-relative anchor up by `count` rows in one pass;
    /// equivalent to `count` single-row evictions, in O(anchors).
    pub(super) fn discard_history_anchors(&mut self, count: usize) {
        if count == 0 {
            return;
        }
        if count == 1 {
            self.graphics.discard_history_row(self.cell_pixels);
        } else {
            self.graphics.discard_history_rows(count, self.cell_pixels);
        }
        // Rows are u32, so any larger count drops everything the same way.
        let count32 = u32::try_from(count).unwrap_or(u32::MAX);
        self.selection = self.selection.and_then(|(a, b)| {
            Some((
                GridPosition {
                    row: a.row.checked_sub(count32)?,
                    ..a
                },
                GridPosition {
                    row: b.row.checked_sub(count32)?,
                    ..b
                },
            ))
        });
        self.blocks
            .retain_mut(|block| shift_rows_up(count32, |d| shift_block_rows(block, d)));
        if let Some(open) = &mut self.open_block
            && !shift_rows_up(count32, |d| shift_open_rows(open, d))
        {
            self.open_block = None;
        }
        if let Some(row) = &mut self.prompt_redraw_start {
            *row = row.saturating_sub(count32);
        }
    }

    pub(super) fn shift_tail_anchors(&mut self) {
        let tail_start = (self.history.len() + self.screen.len()) as u32;
        if let Some((a, b)) = &mut self.selection {
            for point in [a, b] {
                if point.row >= tail_start {
                    point.row = point.row.saturating_add(1);
                }
            }
        }
        for block in &mut self.blocks {
            bump_block_from(block, tail_start, 1);
        }
        if let Some(open) = &mut self.open_block {
            bump_open_from(open, tail_start, 1);
        }
        if let Some(row) = &mut self.prompt_redraw_start
            && *row >= tail_start
        {
            *row = row.saturating_add(1);
        }
    }
}
