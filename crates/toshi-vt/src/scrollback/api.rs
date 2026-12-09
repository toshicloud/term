//! Scrollback public query, selection, search and report API.

use super::*;

impl Scrollback {
    /// Sets the cell size in pixels.
    pub fn set_cell_size(&mut self, width: u32, height: u32) {
        self.cell_pixels = (width.max(1), height.max(1));
    }
    /// Sets the palette used to resolve colors.
    pub fn set_palette(&mut self, palette: crate::Palette) {
        self.base_palette = palette;
    }
    /// Sets the clipboard access policy.
    pub fn set_clipboard_policy(&mut self, policy: crate::ClipboardPolicy) {
        self.clipboard_policy = policy;
    }
    /// Store the configured default cursor shape. Applied while the cursor
    /// still uses the default (no DECSCUSR override). Preserves position and
    /// DEC mode 25 visibility. Restored by CSI 0 q / RIS.
    pub fn set_default_cursor_shape(&mut self, shape: CursorShape) {
        self.default_cursor_shape = shape;
        if self.using_default_cursor {
            self.cursor.shape = shape;
            self.mark_full_dirty();
        }
    }
    /// Store the configured default blink. Same default-vs-override rule as
    /// [`Self::set_default_cursor_shape`].
    pub fn set_default_cursor_blink(&mut self, blink: bool) {
        self.default_cursor_blink = blink;
        if self.using_default_cursor {
            self.cursor_blink = blink;
            self.mark_full_dirty();
        }
    }
    /// Effective blink for the live cursor, including any DECSCUSR override.
    pub fn cursor_blink(&self) -> Option<bool> {
        Some(self.cursor_blink)
    }
    /// Drains pending terminal effects.
    pub fn take_effects(&mut self) -> Vec<crate::TerminalEffect> {
        self.effects.take()
    }
    /// Builds the PTY reply for a clipboard read, if the clipboard policy allows it.
    pub fn clipboard_reply(&self, selection: &str, text: &str, bel: bool) -> Option<Vec<u8>> {
        self.encode_clipboard_reply(selection, text, bel)
    }
    /// Builds the PTY reply for a clipboard read whatever this grid's own
    /// policy: for a host that answers OSC 52 reads under its own setting.
    /// `None` for text over the clipboard limit or an invalid selection.
    pub fn clipboard_reply_for_host(selection: &str, text: &str, bel: bool) -> Option<Vec<u8>> {
        protocol::clipboard_reply_bytes(selection, text, bel)
    }
    /// Hyperlink at the given viewport cell, if any.
    pub fn hyperlink_at(&self, col: u16, row: u16) -> Option<Arc<str>> {
        let abs = self.view_start() + u32::from(row);
        let hist_len = self.history.len_u32();
        let key = if !self.in_alt && abs < hist_len {
            let mut out = None;
            let c = col as usize;
            self.history.with_range(abs, abs + 1, &mut |_, r| {
                out = r.links.get(&c).cloned();
            });
            out
        } else {
            self.tail_row(abs)?.links.get(&(col as usize)).cloned()
        }?;
        match protocol::split_link(&key) {
            (_, None) => Some(key),
            (uri, Some(_)) => Some(Arc::from(uri)),
        }
    }

    /// Hyperlink spans on the visible viewport. Contiguous cells on a row that
    /// share the same `(uri, id)` merge into one half-open column span.
    pub fn viewport_hyperlinks(&self) -> Vec<crate::HyperlinkSpan> {
        let mut out = Vec::new();
        self.collect_viewport_hyperlinks(&mut out);
        out
    }

    /// Application-reported progress (OSC 9;4), if any.
    pub fn progress(&self) -> Option<crate::PaneProgress> {
        self.progress
    }

    /// Update the host color scheme. Returns the `CSI ? 997 ; Ps n` report to
    /// send to the application when mode 2031 is on and the scheme changed.
    pub fn set_color_scheme_dark(&mut self, dark: bool) -> Option<Vec<u8>> {
        if self.color_scheme_dark == dark {
            return None;
        }
        self.color_scheme_dark = dark;
        self.color_scheme_reporting
            .then(|| self.color_scheme_report())
    }

    pub(super) fn color_scheme_report(&self) -> Vec<u8> {
        if self.color_scheme_dark {
            b"\x1b[?997;1n".to_vec()
        } else {
            b"\x1b[?997;2n".to_vec()
        }
    }
    /// Resizes the grid.
    pub fn resize(&mut self, cols: u16, rows: u16) {
        self.sync.end();
        self.resize_grid(cols, rows, &mut []);
    }

    /// Grid size as (columns, rows).
    pub fn dimensions(&self) -> (u16, u16) {
        (self.cols, self.rows)
    }

    /// Map owned anchors through a resize. `None` means the retained text was lost.
    pub fn resize_with_anchors(
        &mut self,
        cols: u16,
        rows: u16,
        anchors: &mut [Option<GridPosition>],
    ) {
        self.sync.end();
        self.resize_grid(cols, rows, anchors);
    }

    /// The grid as a parser sink.
    pub fn as_sink(&mut self) -> &mut dyn VtSink {
        self
    }

    /// Fills `dest` with the visible viewport.
    pub fn snapshot_viewport(&self, dest: &mut FrameSnapshot) {
        if self.sync.overlay(dest) {
            dest.progress = self.progress;
            dest.kitty_keyboard = self.kitty_keyboard();
            return;
        }
        self.write_live_viewport(dest);
    }

    /// Current cursor state.
    pub fn cursor(&self) -> CursorState {
        self.cursor
    }

    /// Scrolls the view by `delta` rows; positive values move into history.
    pub fn scroll_view(&mut self, delta: i32) {
        if self.in_alt {
            return;
        }
        let max = (self.history.len() + self.reflow_tail.len()) as i32;
        let next = (self.view_offset as i32 + delta).clamp(0, max);
        self.view_offset = next as u32;
        self.mark_full_dirty();
    }

    /// Rows the view is scrolled back from the live bottom.
    pub fn scroll_offset(&self) -> u32 {
        self.view_offset
    }

    /// Clear all offscreen scrollback history rows and reset viewport scroll
    /// offset to the live bottom while preserving the active visible screen
    /// grid and cursor.
    pub fn clear_scrollback(&mut self) {
        // Offscreen history only: the live screens, alt state and cursor stay.
        // Anchors (selection, blocks, images) shift exactly as if each row had
        // been evicted, so nothing points at a row that no longer exists.
        let cleared = self.history.len();
        self.history.clear();
        self.discard_history_anchors(cleared);
        self.view_offset = if self.in_alt {
            0
        } else {
            self.reflow_tail.len() as u32
        };
        self.mark_full_dirty();
    }

    /// Scrolls the view so the previous (or next) OSC 133 prompt above (or
    /// below) the view's top row is the top row. Past the newest prompt,
    /// `next` returns to the live bottom. Returns whether the view moved; the
    /// alternate screen never scrolls.
    pub fn jump_to_prompt(&mut self, next: bool) -> bool {
        if self.in_alt {
            return false;
        }
        let top = self.view_start();
        let total = (self.history.len() + self.reflow_tail.len()) as u32;
        let live = self.reflow_tail.len() as u32;
        let prompts = self
            .blocks
            .iter()
            .map(|block| block.prompt_start.row)
            .chain(self.open_block_prompt_row());
        let target = if next {
            prompts.filter(|row| *row > top).min()
        } else {
            prompts.filter(|row| *row < top).max()
        };
        let offset = match target {
            Some(row) => total.saturating_sub(row).max(live),
            None if next => live,
            None => return false,
        };
        if offset == self.view_offset {
            return false;
        }
        self.view_offset = offset.min(total);
        self.mark_full_dirty();
        true
    }

    /// Scrolls back to the live bottom.
    pub fn scroll_to_cursor(&mut self) {
        self.view_offset = if self.in_alt {
            0
        } else {
            self.reflow_tail.len() as u32
        };
        self.mark_full_dirty();
    }

    /// Total number of retained rows.
    pub fn line_count(&self) -> u32 {
        if self.in_alt {
            self.alt.len() as u32
        } else {
            (self.history.len() + self.screen.len() + self.reflow_tail.len()) as u32
        }
    }

    /// Sets the terminal title.
    pub fn set_title(&mut self, title: &str) {
        self.title = title.to_string();
    }

    /// Terminal title.
    pub fn title(&self) -> &str {
        &self.title
    }

    /// Whether the alternate screen is active.
    pub fn in_alt(&self) -> bool {
        self.in_alt
    }

    /// Compact unused capacity / compress idle history. Used for background tabs.
    pub fn compact(&mut self) {
        self.normalize_primary();
        self.free.clear();
        // Seal + trim only; encoding/compression never runs under the mux.
        self.history.compact();
    }

    /// Text of a viewport row.
    pub fn line_text(&self, row_from_top: u16) -> String {
        let abs = self.view_start() + u32::from(row_from_top);
        let hist_len = self.history.len_u32();
        if !self.in_alt && abs < hist_len {
            let mut out = String::new();
            let width = self.cols as usize;
            self.history.with_range(abs, abs + 1, &mut |_, r| {
                out = r.text(0..width);
            });
            out
        } else {
            self.tail_row(abs)
                .map(|r| r.text(0..self.cols as usize))
                .unwrap_or_default()
        }
    }

    /// Physical rows of the primary buffer (scrollback history, then primary
    /// screen rows, then any reflow tail), counted from the tail.
    ///
    /// `offset_from_tail` 0 is the last primary-buffer row. Returns rows
    /// `[total - offset - n, total - offset)` in top-to-bottom order, with
    /// `n ≤ max_lines`. Stops before a row that would push the UTF-8 text
    /// total past `max_bytes` and sets `truncated`. A single row larger than
    /// `max_bytes` is cut at a char boundary with `truncated` set. Offset ≥
    /// total returns empty `lines`. Must not scroll, must not call
    /// [`Self::history_text`], must not materialize all history, and must not
    /// emit escapes.
    pub fn tail_lines(
        &self,
        offset_from_tail: usize,
        max_lines: usize,
        max_bytes: usize,
    ) -> Option<TailLines> {
        Some(self.primary_tail_lines(offset_from_tail, max_lines, max_bytes))
    }

    /// Primary-buffer rows a stopped checkpoint should save: like
    /// [`Self::tail_lines`] at offset 0, but ending before trailing rows that
    /// are unused viewport padding. Trailing rows at or below the primary
    /// cursor row that are blank and not soft-wrapped are left out; every row
    /// above the cursor row, blank or not, is kept. `total_lines` counts rows
    /// up to that end, so `total_lines - lines.len()` older rows were left
    /// out; `truncated` still reports only the byte cap.
    pub fn checkpoint_tail_lines(&self, max_lines: usize, max_bytes: usize) -> Option<TailLines> {
        let end = self.primary_checkpoint_end();
        Some(self.primary_lines_before(end, end, max_lines, max_bytes))
    }

    /// Finds matches of `query`.
    pub fn search(&self, query: &str) -> Vec<SearchHit> {
        search_grid(self, query)
    }

    /// Rows from `from_global` (clamped to the oldest retained row) for an
    /// incremental search. Returns up to `max` rows, extended past `max` only
    /// to finish a soft-wrapped line (at most 256 extra rows), so a chunk ends
    /// at a line boundary or at `end_global`. `max == 0` returns the bounds
    /// with no rows. Rows cover the same history and active-screen rows
    /// `search` matches.
    pub fn search_rows(&self, from_global: u64, max: usize) -> Option<SearchRows> {
        let base = self.history.base_global();
        let hist_len = if self.in_alt {
            0
        } else {
            self.history.len_u32()
        };
        let tail_len = if self.in_alt {
            0
        } else {
            self.reflow_tail.len() as u32
        };
        // Logical index space covered by the private row readers: history, the
        // `rows` live-screen rows, then the reflow tail (alt: screen only).
        let total = if self.in_alt {
            self.alt.len() as u32
        } else {
            hist_len + u32::from(self.rows) + tail_len
        };
        let first_global = base;
        let screen_global = base + u64::from(hist_len);
        let end_global = base + u64::from(total);
        let start = from_global
            .saturating_sub(first_global)
            .min(u64::from(total)) as u32;
        let mut rows = Vec::new();
        if max > 0 && start < total {
            let batch = max.min((total - start) as usize);
            let mut next = start;
            let hi = start + batch as u32;
            self.for_each_logical_row_range(next, hi, &mut |abs, row| {
                rows.push(export_search_row(first_global, abs, row));
            });
            next = hi;
            // Extend past `max` only far enough to finish a soft-wrapped line.
            let mut extra = 0usize;
            while extra < 256 && next < total && rows.last().is_some_and(|r| r.wrapped) {
                let hi = next + 1;
                self.for_each_logical_row_range(next, hi, &mut |abs, row| {
                    rows.push(export_search_row(first_global, abs, row));
                });
                next = hi;
                extra += 1;
            }
        }
        Some(SearchRows {
            first_global,
            screen_global,
            end_global,
            rows,
        })
    }

    /// Retained history as text.
    pub fn history_text(&self) -> String {
        let mut s = String::new();
        if !self.in_alt {
            // Streaming path: cold/packed chunks emit text directly from the
            // checked encoded representation (no Row/cell/map materialization).
            self.history.append_history_text(&mut s);
        }
        for r in 0..self.rows as usize {
            if let Some(row) = self.screen_row(r) {
                row.append_text(&mut s, 0..row.used);
                if !row.wrapped {
                    s.push('\n');
                }
            }
        }
        if !self.in_alt {
            for row in &self.reflow_tail {
                row.append_text(&mut s, 0..row.used);
                if !row.wrapped {
                    s.push('\n');
                }
            }
        }
        s
    }

    /// Selection input uses viewport cells; the grid owns retained-text anchors.
    pub fn set_selection(&mut self, selection: Option<SelectionRange>) {
        let top = self.view_start();
        self.selection = selection.map(|selection| {
            let a = (selection.start_row, selection.start_col);
            let b = (selection.end_row, selection.end_col);
            let (start, end) = if a <= b { (a, b) } else { (b, a) };
            (
                GridPosition {
                    row: top + u32::from(start.0),
                    col: start.1,
                },
                GridPosition {
                    row: top + u32::from(end.0),
                    col: end.1,
                },
            )
        });
    }

    /// Text of the current selection, if any.
    pub fn copy_selection(&self) -> Option<String> {
        let (start, end) = self.selection?;
        let mut out = String::new();
        // Only the selected logical range is traversed: copying resident rows
        // never visits or decodes history.
        self.for_each_logical_row_range(start.row, end.row + 1, &mut |abs, row| {
            let mut c0 = if abs == start.row {
                start.col as usize
            } else {
                0
            };
            if row
                .cells
                .get(c0)
                .is_some_and(|c| c.attrs.contains(Attr::WIDE_CONT))
            {
                c0 = c0.saturating_sub(1);
            }
            let c1 = if abs == end.row {
                (end.col as usize + 1).min(row.used)
            } else {
                row.used
            };
            row.append_text(&mut out, c0..c1);
            if abs != end.row && !row.wrapped {
                out.push('\n');
            }
        });
        Some(out)
    }

    /// Reported working directory.
    pub fn cwd(&self) -> &str {
        &self.cwd
    }

    /// Drains replies that must be written to the PTY.
    pub fn take_replies(&mut self) -> Vec<Vec<u8>> {
        self.replies.take()
    }

    /// Drains pending notifications as (title, body) pairs.
    pub fn take_notifications(&mut self) -> Vec<(String, String)> {
        self.notifications.take()
    }
    /// Drains pending host events.
    pub fn take_host_events(&mut self) -> Vec<crate::HostEvent> {
        self.host_events.take()
    }

    /// Current agent status reported via OSC 7501, if any.
    pub fn agent_status(&self) -> Option<&crate::AgentStatus> {
        self.agent_status.as_ref()
    }

    /// Drains pending OSC 7501 agent status transitions.
    pub fn take_agent_status_events(&mut self) -> Vec<crate::Osc7501Event> {
        self.agent_status_events.take()
    }

    /// Packs up to `max_chunks` cold history chunks (LZ4), keeping the
    /// viewport and the most recent history rows raw.
    pub fn pack_cold_history(&mut self, max_chunks: usize) -> crate::PackStats {
        let hot = self.cold_hot_range(PACK_HOT_TAIL_ROWS);
        let chunks_packed = self.pack_cold_chunks(hot, max_chunks);
        self.pack_stats(chunks_packed)
    }

    /// Seals and trims history, then packs every eligible cold chunk.
    pub fn compact_cold(&mut self) -> crate::PackStats {
        self.history.compact();
        self.pack_cold_history(usize::MAX)
    }

    /// Enables or disables automatic cold-history packing on row commit.
    pub fn set_auto_pack_cold(&mut self, enabled: bool) {
        self.auto_pack_cold = enabled;
    }

    /// Whether cold history is packed automatically on row commit.
    pub fn auto_pack_cold(&self) -> bool {
        self.auto_pack_cold
    }

    fn pack_stats(&self, chunks_packed: usize) -> crate::PackStats {
        let a = self.history.accounting();
        crate::PackStats {
            chunks_packed,
            cold_chunks: a.cold_chunks,
            packed_chunks: a.packed_chunks,
            raw_chunks: a.raw_chunks,
            cold_rows: a.cold_rows as usize,
            raw_rows: a.raw_live_rows as usize,
            cold_body_bytes: usize::try_from(a.cold_body_bytes).unwrap_or(usize::MAX),
            raw_cells_bytes: usize::try_from(a.raw_cells_bytes).unwrap_or(usize::MAX),
        }
    }

    /// Recorded shell prompt marks.
    pub fn prompt_marks(&self) -> &[PromptMark] {
        if !self.in_alt && self.view_offset == self.reflow_tail.len() as u32 {
            &self.prompt_marks
        } else {
            &[]
        }
    }

    /// Finished OSC 133 command blocks, oldest first.
    pub fn blocks(&self) -> &[CommandBlock] {
        &self.blocks
    }

    /// Absolute row of the still-open OSC 133 block's prompt (`open_block`),
    /// while one is open (command running, or prompt printed and not yet
    /// closed by D).
    pub fn open_block_prompt_row(&self) -> Option<u32> {
        self.open_block.as_ref().map(|open| open.prompt_start.row)
    }

    /// OSC 133 C without D (`pending_cmd`). `None` is unknown.
    /// Not prompt A/B, not `open_block`, not OS readiness.
    pub fn command_running(&self) -> Option<bool> {
        Some(self.pending_cmd)
    }

    /// Command + output text for `id`. `redact` applies a small secret regex
    /// set (not a full scanner).
    pub fn block_text(&self, id: u64, redact: bool) -> Option<String> {
        let block = self.blocks.iter().find(|b| b.id == id)?;
        let mut text = if block.command.is_empty() {
            block.output.clone()
        } else if block.output.is_empty() {
            block.command.clone()
        } else {
            format!("{}\n{}", block.command, block.output)
        };
        if redact {
            text = redact_secrets(&text);
        }
        Some(text)
    }

    /// Active Kitty keyboard protocol flags.
    pub fn kitty_keyboard(&self) -> u8 {
        self.keyboard[usize::from(self.in_alt)].flags
    }

    /// Whether bracketed paste mode is on.
    pub fn bracketed_paste(&self) -> bool {
        self.input_modes.bracketed_paste
    }

    /// ANSI mode 20 (LNM): LF/VT/FF also move to the left margin.
    pub fn linefeed_mode(&self) -> bool {
        self.lnm
    }

    /// DEC mode 5 (DECSCNM): screen-wide reverse video.
    pub fn reverse_video(&self) -> bool {
        self.reverse_video
    }

    /// DEC modes 45/1045: backspace at column 0 wraps to the previous wrapped row.
    pub fn reverse_wraparound(&self) -> bool {
        self.reverse_wraparound
    }

    /// DEC mode 1007: alternate scroll (wheel as cursor keys on the alt screen).
    pub fn alternate_scroll(&self) -> bool {
        self.alternate_scroll
    }

    /// DEC mode 1016: mouse reports use SGR pixel coordinates.
    pub fn mouse_sgr_pixels(&self) -> bool {
        self.mouse_sgr_pixels
    }

    /// DEC mode 2048: in-band resize notifications requested.
    pub fn in_band_resize(&self) -> bool {
        self.in_band_resize
    }

    /// Current horizontal tab stops.
    pub fn tabstops(&self) -> &Tabstops {
        &self.tabstops
    }

    /// Current input-related terminal modes.
    pub fn input_modes(&self) -> InputModes {
        InputModes {
            kitty_keyboard: self.kitty_keyboard(),
            ..self.input_modes
        }
    }

    /// Exit status of the last finished command, if known.
    pub fn last_exit_code(&self) -> Option<i32> {
        self.last_exit
    }

    /// Converts hits into highlight spans for the current viewport, marking hit `current`.
    pub fn search_spans(&self, hits: &[SearchHit], current: usize) -> Vec<SearchSpan> {
        let (cols, rows) = self.dimensions();
        let top = self
            .line_count()
            .saturating_sub(u32::from(rows))
            .saturating_sub(self.scroll_offset());
        let mut spans = Vec::new();
        for (i, hit) in hits.iter().enumerate() {
            let end = hit.end_row.min(top + u32::from(rows).saturating_sub(1));
            for row in hit.abs_row.max(top)..=end {
                let start_col = if row == hit.abs_row { hit.col } else { 0 };
                let end_col = if row == hit.end_row {
                    hit.end_col
                } else {
                    cols
                };
                if start_col < end_col {
                    spans.push(SearchSpan {
                        row: (row - top) as u16,
                        start_col,
                        end_col: end_col.min(cols),
                        current: i == current,
                    });
                }
            }
        }
        spans
    }
}
