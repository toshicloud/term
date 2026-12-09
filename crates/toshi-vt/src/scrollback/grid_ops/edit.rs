use super::*;

/// Combining code points kept per cell after the base (UAX #29 cluster cap).
const MAX_GRAPHEME_COMBINING: usize = 16;
/// UTF-8 bytes kept per stored grapheme cluster.
const MAX_GRAPHEME_BYTES: usize = 64;

impl Scrollback {
    pub(crate) fn backspace(&mut self) {
        self.wrap_pending = false;
        if self.cursor.col > 0 {
            self.cursor.col -= 1;
        } else if self.reverse_wraparound
            && self.cursor.row > 0
            && self
                .screen_row(usize::from(self.cursor.row) - 1)
                .is_some_and(|r| r.wrapped)
        {
            // DEC 45/1045: reverse wraparound onto the previous soft-wrapped row.
            self.cursor.row -= 1;
            self.cursor.col = self.cols.saturating_sub(1);
        }
    }

    /// HT: advance to the next tab stop, bounded by the right margin.
    pub(crate) fn tab(&mut self) {
        self.tab_forward(1);
    }

    fn tab_forward(&mut self, count: u16) {
        let limit = if self.cursor.col <= self.scroll_right {
            self.scroll_right
        } else {
            self.cols.saturating_sub(1)
        };
        let next = self.tabstops.next(self.cursor.col, count);
        self.cursor.col = next.min(limit.max(self.cursor.col));
    }

    /// CHT (`CSI Ps I`): advance `count` tab stops.
    pub(crate) fn cursor_tab_forward(&mut self, count: u16) {
        self.wrap_pending = false;
        self.tab_forward(count.max(1));
    }

    /// CBT (`CSI Ps Z`): move back `count` tab stops, bounded by the left margin.
    pub(crate) fn cursor_tab_backward(&mut self, count: u16) {
        self.wrap_pending = false;
        let left = if self.cursor.col < self.scroll_left {
            0
        } else {
            self.scroll_left
        };
        let prev = self.tabstops.prev(self.cursor.col, count.max(1));
        self.cursor.col = prev.max(left).min(self.cursor.col);
    }

    /// HTS (`ESC H`): set a tab stop at the cursor column.
    pub(crate) fn set_tab_stop(&mut self) {
        self.tabstops.set(self.cursor.col);
    }

    /// TBC (`CSI Ps g`): 0 clears the cursor column, 3 clears all stops.
    pub(crate) fn clear_tab_stops(&mut self, mode: i32) {
        match mode {
            0 => self.tabstops.clear(self.cursor.col),
            3 => self.tabstops.clear_all(),
            _ => {}
        }
    }

    pub(crate) fn put_char(&mut self, c: char) {
        if self.extend_grapheme(c) {
            return;
        }
        let width = if c == placeholder::PLACEHOLDER {
            1
        } else {
            UnicodeWidthChar::width(c).unwrap_or(0) as u16
        };
        // Without a preceding cluster there is no cell to attach a combining mark to.
        if width == 0 {
            return;
        }
        // Ghostty Terminal.zig print: resolve pending wrap before IRM.
        if self.wrap_pending && self.wrap {
            self.soft_wrap_marking_source();
        }
        // Then insertBlanks when not at the (post-wrap) line end.
        if self.insert_mode && self.cursor.col.saturating_add(width) < self.right_limit() {
            self.insert_chars(width);
        }
        let mut attrs = self.pen.attrs;
        if self.protected_write {
            attrs.insert(Attr::PROTECTED);
        }
        let cell = Cell {
            ch: c as u32,
            fg: self.pen.fg,
            bg: self.pen.bg,
            attrs,
        };
        self.place_cluster(cell, None, width);
    }

    fn extend_grapheme(&mut self, c: char) -> bool {
        if !self.grapheme_clustering {
            return false;
        }
        let Some(mut col) = (if self.wrap_pending {
            Some(self.cursor.col)
        } else {
            self.cursor.col.checked_sub(1)
        }) else {
            return false;
        };
        let Some(row) = self.screen_row(self.cursor.row as usize) else {
            return false;
        };
        if row
            .cells
            .get(col as usize)
            .is_some_and(|cell| cell.attrs.contains(Attr::WIDE_CONT))
        {
            col = col.saturating_sub(1);
        }
        let Some(&cell) = row.cells.get(col as usize) else {
            return false;
        };
        let cluster = row.clusters.get(&(col as usize));
        // Zero-allocation fast path: a standalone base after a standalone base
        // never joins (UAX #29 GB999), so skip the segmentation entirely.
        let last = cluster
            .and_then(|s| s.chars().next_back())
            .unwrap_or_else(|| cell.glyph());
        if is_standalone_base(c) && is_standalone_base(last) {
            return false;
        }
        // Candidate cluster on the stack: stored clusters never exceed
        // `MAX_GRAPHEME_BYTES`, so base + one char always fits without heap
        // allocation; only a successful join (stored as `Arc<str>`) allocates.
        let mut glyph = [0u8; 4];
        let base: &str = match cluster {
            Some(s) => s,
            None => cell.glyph().encode_utf8(&mut glyph),
        };
        let total = base.len() + c.len_utf8();
        let mut stack = [0u8; MAX_GRAPHEME_BYTES + 4];
        if total > stack.len() {
            return false;
        }
        stack[..base.len()].copy_from_slice(base.as_bytes());
        c.encode_utf8(&mut stack[base.len()..total]);
        let Ok(text) = std::str::from_utf8(&stack[..total]) else {
            return false;
        };
        if text.graphemes(true).count() != 1 {
            return false;
        }
        // `c` extends the cluster: past either cap, drop the excess mark so a
        // Zalgo flood can neither grow memory nor spill into new cells.
        if total > MAX_GRAPHEME_BYTES || base.chars().count() > MAX_GRAPHEME_COMBINING {
            return true;
        }
        let width = cluster_width(text);
        let text: Arc<str> = Arc::from(text);
        let old_width = if cell.attrs.contains(Attr::WIDE) {
            2
        } else {
            1
        };
        // Preserve the base cell's stored underline color across erase+rewrite;
        // current pen.underline still applies to subsequent new glyphs.
        let saved_underline = row.underline.get(&(col as usize)).copied();
        let blank = self.pen.cell_space();
        let Some(visible) = self.vis_row_mut(self.cursor.row as usize) else {
            return false;
        };
        // Erasing the old footprint also drops a stale WIDE/WIDE_CONT pair when
        // VS15 narrows an emoji to text presentation.
        visible.erase(col as usize..col as usize + old_width, blank);
        // The old footprint is gone from this row even if the widened cluster
        // wraps onto the next one.
        self.mark_row_dirty(self.cursor.row);
        self.cursor.col = col;
        self.wrap_pending = false;
        let pen_underline = self.pen.underline;
        self.pen.underline = saved_underline;
        self.place_cluster(cell, Some(text), width);
        self.pen.underline = pen_underline;
        true
    }

    /// [`Self::soft_wrap`] that also reports the row being left as changed:
    /// its `wrapped` flag flips even when no cell on it is written afterwards.
    fn soft_wrap_marking_source(&mut self) {
        self.mark_row_dirty(self.cursor.row);
        self.soft_wrap();
    }

    fn place_cluster(&mut self, mut cell: Cell, text: Option<Arc<str>>, width: u16) {
        let hyperlink = self.hyperlink.clone();
        let underline = self.pen.underline;
        if self.wrap_pending && self.wrap {
            self.soft_wrap_marking_source();
        }
        self.wrap_pending = false;
        let right_limit = self.right_limit();
        let w = width.min(right_limit).max(1);
        if u32::from(self.cursor.col) + u32::from(w) > u32::from(right_limit) {
            if self.wrap {
                self.soft_wrap_marking_source();
            } else {
                self.cursor.col = right_limit.saturating_sub(w.max(1));
            }
        }
        let col = self.cursor.col as usize;
        let row = self.cursor.row as usize;
        cell.attrs.remove(Attr::WIDE | Attr::WIDE_CONT);
        if w == 2 {
            cell.attrs.insert(Attr::WIDE);
        }
        let blank = self.pen.cell_space();
        if let Some(dst) = self.vis_row_mut(row)
            && col < dst.cells.len()
        {
            dst.prepare_overwrite(col..col + w as usize, blank);
            dst.cells[col] = cell;
            if w >= 2 && col + 1 < dst.cells.len() {
                dst.cells[col + 1] = Cell {
                    ch: 0,
                    fg: cell.fg,
                    bg: cell.bg,
                    attrs: Attr((cell.attrs.0 & !Attr::WIDE) | Attr::WIDE_CONT),
                };
            }
            if let Some(text) = text {
                dst.clusters.insert(col, text);
            }
            if let Some(link) = hyperlink {
                for c in col..col + w as usize {
                    dst.links.insert(c, link.clone());
                }
            }
            if let Some(color) = underline {
                for c in col..col + w as usize {
                    dst.underline.insert(c, color);
                }
            }
            dst.used = dst.used.max(col + w as usize);
        }
        self.cursor.col = self.cursor.col.saturating_add(w);
        if self.cursor.col >= right_limit {
            if self.wrap {
                self.cursor.col = right_limit.saturating_sub(1);
                self.wrap_pending = true;
            } else {
                self.cursor.col = right_limit.saturating_sub(1);
            }
        }
        self.keep_live_follow();
        self.mark_row_dirty(self.cursor.row);
    }

    pub(crate) fn erase_in_display(&mut self, mode: i32, selective: bool) {
        self.normalize_primary();
        let blank = self.pen.cell_space();
        let cursor_row = self.cursor.row as usize;
        let cursor_col = self.cursor.col as usize;
        let origin = if self.in_alt {
            0
        } else {
            self.history.len() as i32
        };
        let removed_image = match mode {
            0 => self.graphics.erase_rect(
                self.in_alt,
                origin + self.cursor.row as i32 + 1,
                0,
                origin + self.rows as i32 - 1,
                self.cols - 1,
                self.cell_pixels,
            ),
            1 => self.graphics.erase_rect(
                self.in_alt,
                origin,
                0,
                origin + self.cursor.row as i32 - 1,
                self.cols - 1,
                self.cell_pixels,
            ),
            2 | 3 => self.graphics.erase_rect(
                self.in_alt,
                origin,
                0,
                origin + self.rows as i32 - 1,
                self.cols - 1,
                self.cell_pixels,
            ),
            _ => false,
        };
        // A cascaded relative child may sit outside the erased rows.
        if removed_image {
            self.mark_full_dirty();
        }
        match mode {
            0 => {
                self.erase_in_line(0, selective);
                let grid = self.grid_mut();
                for row in grid.iter_mut().skip(cursor_row + 1) {
                    if selective {
                        row.clear_unprotected(blank);
                    } else {
                        row.clear(blank);
                    }
                }
            }
            1 => {
                self.erase_in_line(1, selective);
                let grid = self.grid_mut();
                for r in 0..cursor_row {
                    if r < grid.len() {
                        if selective {
                            grid[r].clear_unprotected(blank);
                        } else {
                            grid[r].clear(blank);
                        }
                    }
                }
            }
            2 => {
                let grid = self.grid_mut();
                for r in grid.iter_mut() {
                    if selective {
                        r.clear_unprotected(blank);
                    } else {
                        r.clear(blank);
                    }
                }
                // Ghostty eraseDisplay .complete: always clear pending wrap
                // (Terminal.zig ~2547), including selective DECSED.
                self.wrap_pending = false;
            }
            // ED 3 (xterm "erase saved lines") drops primary scrollback only.
            // DECSED `?3J` and the alternate screen keep it; the cursor,
            // visible grid and pending wrap are untouched.
            3 if !selective && !self.in_alt => self.clear_scrollback(),
            _ => {}
        }
        let _ = cursor_col;
        self.mark_full_dirty();
    }

    pub(crate) fn erase_in_line(&mut self, mode: i32, selective: bool) {
        let row = self.cursor.row as i32
            + if self.in_alt {
                0
            } else {
                self.history.len() as i32
            };
        // Ghostty eraseLine: expand over a wide pair at the cursor so selective
        // and normal erases do not leave a split unprotected half.
        let (left, right) = match mode {
            0 => {
                let mut col = self.cursor.col;
                if col > 0
                    && let Some(r) = self.screen_row(self.cursor.row as usize)
                    && r.cells
                        .get(col as usize)
                        .is_some_and(|c| c.attrs.contains(Attr::WIDE_CONT))
                {
                    col -= 1;
                }
                (col, self.cols.saturating_sub(1))
            }
            1 => {
                let mut col = self.cursor.col;
                if let Some(r) = self.screen_row(self.cursor.row as usize)
                    && r.cells
                        .get(col as usize)
                        .is_some_and(|c| c.attrs.contains(Attr::WIDE))
                {
                    col = col.saturating_add(1).min(self.cols.saturating_sub(1));
                }
                (0, col)
            }
            2 => (0, self.cols.saturating_sub(1)),
            _ => return,
        };
        // A removed image (or a relative child cascaded with it, possibly on
        // another row) changes more than the erased cells.
        if self
            .graphics
            .erase_rect(self.in_alt, row, left, row, right, self.cell_pixels)
        {
            self.mark_full_dirty();
        }
        self.normalize_primary();
        let blank = self.pen.cell_space();
        let row = self.cursor.row as usize;
        let grid = self.grid_mut();
        if row >= grid.len() {
            return;
        }
        let cols = grid[row].cells.len();
        let start = left as usize;
        let end = (right as usize).saturating_add(1).min(cols);
        if selective {
            match mode {
                0 | 1 => grid[row].erase_unprotected(start..end, blank),
                2 => grid[row].clear_unprotected(blank),
                _ => {}
            }
        } else {
            match mode {
                0 => grid[row].erase(start..cols, blank),
                1 => grid[row].erase(0..end, blank),
                2 => grid[row].clear(blank),
                _ => {}
            }
        }
        // Ghostty eraseLine: after a valid mode, pending_wrap is false
        // (Terminal.zig L2435-2437). Invalid modes already returned above.
        self.wrap_pending = false;
        self.mark_row_dirty(self.cursor.row);
    }

    pub(crate) fn erase_chars(&mut self, count: usize) {
        let col = self.cursor.col as usize;
        let blank = self.pen.cell_space();
        if let Some(row) = self.vis_row_mut(self.cursor.row as usize) {
            let start = col.min(row.cells.len());
            let end = start.saturating_add(count.max(1)).min(row.cells.len());
            // ECH replaces cells in place with the current erase colors.
            // It neither shifts the remaining text nor advances the cursor.
            row.erase(start..end, blank);
        }
        self.mark_row_dirty(self.cursor.row);
    }
}
