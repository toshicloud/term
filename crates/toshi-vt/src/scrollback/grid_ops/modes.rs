use super::*;

impl Scrollback {
    pub(crate) fn set_mode(&mut self, params: &[i32], intermediates: &[u8], enable: bool) {
        let dec = intermediates.first() == Some(&b'?');
        for &p in params {
            if dec {
                match p {
                    1 => self.input_modes.app_cursor = enable,
                    5 => self.reverse_video = enable,
                    6 => {
                        // Ghostty stream_handler: home on every origin set/reset.
                        self.origin = enable;
                        self.set_cursor_pos(1, 1);
                    }
                    7 => self.wrap = enable,
                    25 => self.cursor.visible = enable,
                    // Ghostty: ignore DEC12 when a concrete default blink is set.
                    // Trex `[cursor].blink` is always bool, so DEC12 never sticks.
                    12 => {}
                    // Ghostty stream_handler setMode: store raw mode, then switch.
                    47 => {
                        self.mode_alt_47 = enable;
                        self.switch_screen_mode(SwitchScreenMode::Legacy47, enable);
                    }
                    1047 => {
                        self.mode_alt_1047 = enable;
                        self.switch_screen_mode(SwitchScreenMode::Opt1047, enable);
                    }
                    1049 => {
                        self.mode_alt_1049 = enable;
                        self.switch_screen_mode(SwitchScreenMode::Opt1049, enable);
                    }
                    1000 | 1002 | 1003 => {
                        self.input_modes.mouse_tracking = if !enable {
                            MouseTracking::Off
                        } else {
                            match p {
                                1000 => MouseTracking::PressRelease,
                                1002 => MouseTracking::ButtonMotion,
                                _ => MouseTracking::AnyMotion,
                            }
                        };
                    }
                    1004 => self.input_modes.focus_reporting = enable,
                    1006 => self.input_modes.mouse_sgr = enable,
                    1007 => self.alternate_scroll = enable,
                    1016 => self.mouse_sgr_pixels = enable,
                    45 | 1045 => self.reverse_wraparound = enable,
                    1048 => {
                        self.mode_1048 = enable;
                        if enable {
                            self.save_cursor();
                        } else {
                            self.restore_cursor();
                        }
                    }
                    2048 => self.in_band_resize = enable,
                    2004 => self.input_modes.bracketed_paste = enable,
                    2026 => {}
                    2027 => self.grapheme_clustering = enable,
                    2031 => self.color_scheme_reporting = enable,
                    69 => {
                        self.lr_margin = enable;
                        if !enable {
                            self.scroll_left = 0;
                            self.scroll_right = self.cols.saturating_sub(1);
                        }
                    }
                    _ => {}
                }
            } else if intermediates.is_empty() {
                // ANSI modes (no private marker). IRM = 4.
                match p {
                    4 => self.insert_mode = enable,
                    20 => self.lnm = enable,
                    _ => {}
                }
            }
        }
    }

    /// Current boolean state of a DEC private mode, if Trex tracks it.
    fn dec_mode_state(&self, mode: i32) -> Option<bool> {
        match self.mode_report_code(mode, false) {
            1 => Some(true),
            2 => Some(false),
            _ => None,
        }
    }

    /// XTSAVE (`CSI ? Pm s`): remember each listed mode; empty list saves all.
    pub(crate) fn xtsave(&mut self, params: &[i32]) {
        let modes: &[i32] = if params.is_empty() {
            XT_TRACKED_DEC_MODES
        } else {
            params
        };
        for &mode in modes {
            if let Some(state) = self.dec_mode_state(mode) {
                self.saved_dec_modes.insert(mode, state);
            }
        }
    }

    /// XTRESTORE (`CSI ? Pm r`): re-apply saved modes; empty list restores all.
    pub(crate) fn xtrestore(&mut self, params: &[i32]) {
        let modes: &[i32] = if params.is_empty() {
            XT_TRACKED_DEC_MODES
        } else {
            params
        };
        let is_alt = |mode: i32| matches!(mode, 47 | 1047 | 1049);
        let saved_state = |sb: &Self, mode: i32| sb.saved_dec_modes.get(&mode).copied();
        // Alternate-screen modes toggle one shared screen, so apply order
        // matters: leave the alternate screen first, enter it last, otherwise
        // a later reset (e.g. 1049) undoes an earlier set (e.g. 47).
        let resets = modes
            .iter()
            .copied()
            .filter(|&m| is_alt(m) && saved_state(self, m) == Some(false));
        let others = modes.iter().copied().filter(|&m| !is_alt(m));
        let sets = modes
            .iter()
            .copied()
            .filter(|&m| is_alt(m) && saved_state(self, m) == Some(true));
        let ordered: Vec<i32> = resets.chain(others).chain(sets).collect();
        for mode in ordered {
            let Some(saved) = saved_state(self, mode) else {
                continue;
            };
            // Skip modes already in the saved state: re-applying 1000/1002/1003
            // would otherwise clobber a different active tracking level. An
            // alternate-screen set still applies when an earlier reset in this
            // restore left the primary screen active, even though the mode's
            // own flag already reads set.
            let alt_set_needed = saved && is_alt(mode) && !self.in_alt;
            if alt_set_needed || self.dec_mode_state(mode) != Some(saved) {
                self.set_mode(&[mode], b"?", saved);
            }
        }
    }

    fn take_live(&self) -> LiveScreen {
        LiveScreen {
            cursor: self.cursor,
            pen: self.pen,
            wrap_pending: self.wrap_pending,
            protected_write: self.protected_write,
        }
    }

    fn install_live(&mut self, live: LiveScreen) {
        self.cursor = live.cursor;
        self.pen = live.pen;
        self.wrap_pending = live.wrap_pending;
        self.protected_write = live.protected_write;
    }

    fn cursor_copy(&mut self, from: LiveScreen) {
        self.install_live(from);
        self.clamp_cursor();
    }

    /// Transition-local ED complete: dest pen + Ghostty wrap clear.
    fn erase_active_complete_for_switch(&mut self) {
        if self.in_alt {
            self.graphics.clear_alt();
        }
        self.erase_in_display(2, false);
        self.wrap_pending = false;
    }

    /// Ghostty `switchScreen`: real switch only. Copies live charset, ends
    /// the active hyperlink, and stashes the inactive-primary reflow cursor.
    /// Returns the outgoing live state for a later `cursorCopy`.
    fn switch_screen(&mut self, to_alt: bool) -> Option<LiveScreen> {
        self.normalize_primary();
        if to_alt == self.in_alt {
            return None;
        }
        self.hyperlink = None;
        self.selection = None;
        let outgoing = self.take_live();
        let incoming = self.other_live;
        self.other_live = outgoing;
        self.install_live(incoming);
        if to_alt {
            self.main_cursor = outgoing.cursor;
            self.main_wrap_pending = outgoing.wrap_pending;
            self.ensure_alt();
            self.charset_alt = self.charset_primary;
            self.in_alt = true;
            self.view_offset = 0;
        } else {
            self.charset_primary = self.charset_alt;
            self.in_alt = false;
            self.view_offset = self.reflow_tail.len() as u32;
            self.clamp_cursor();
        }
        self.mark_full_dirty();
        Some(outgoing)
    }

    /// Ghostty `switchScreenMode` for 47 / 1047 / 1049 (xterm charproc order).
    fn switch_screen_mode(&mut self, mode: SwitchScreenMode, enabled: bool) {
        if mode == SwitchScreenMode::Opt1047 && !enabled && self.in_alt {
            self.erase_active_complete_for_switch();
        }
        if mode == SwitchScreenMode::Opt1049 && enabled {
            self.save_cursor();
        }
        let outgoing = self.switch_screen(enabled);
        match mode {
            SwitchScreenMode::Legacy47 | SwitchScreenMode::Opt1047 => {
                if let Some(old) = outgoing {
                    self.cursor_copy(old);
                }
            }
            SwitchScreenMode::Opt1049 => {
                if enabled {
                    self.erase_active_complete_for_switch();
                    if let Some(old) = outgoing {
                        self.cursor_copy(old);
                    }
                } else {
                    self.restore_cursor();
                }
            }
        }
        self.mark_full_dirty();
    }

    pub(crate) fn delete_chars(&mut self, n: u16) {
        self.normalize_primary();
        let n = n.max(1) as usize;
        let row = self.cursor.row as usize;
        let col = self.cursor.col as usize;
        let blank = self.pen.cell_space();
        let left = self.scroll_left as usize;
        let end = (self.scroll_right as usize).saturating_add(1);
        let grid = self.grid_mut();
        if row >= grid.len() {
            return;
        }
        if col < left || col >= end {
            return;
        }
        let row = &mut grid[row];
        let rem = end - col;
        let n = n.min(rem);
        row.shift_col_range_left(col, end, n, blank);
        self.mark_row_dirty(self.cursor.row);
    }

    pub(crate) fn insert_chars(&mut self, n: u16) {
        // Ghostty insertBlanks: clear pending wrap without wrapping first.
        self.wrap_pending = false;
        self.normalize_primary();
        let n = n.max(1) as usize;
        let row = self.cursor.row as usize;
        let col = self.cursor.col as usize;
        let blank = self.pen.cell_space();
        let left = self.scroll_left as usize;
        let end = (self.scroll_right as usize).saturating_add(1);
        let grid = self.grid_mut();
        if row >= grid.len() {
            return;
        }
        if col < left || col >= end {
            return;
        }
        let row = &mut grid[row];
        let rem = end - col;
        let n = n.min(rem);
        if row
            .cells
            .get(col)
            .is_some_and(|c| c.attrs.contains(Attr::WIDE_CONT))
        {
            row.erase(col..col + 1, blank);
        }
        row.shift_col_range_right(col, end, n, blank);
        self.mark_row_dirty(self.cursor.row);
    }

    pub(crate) fn insert_lines(&mut self, n: u16) {
        if self.cursor.row < self.scroll_top
            || self.cursor.row > self.scroll_bottom
            || self.cursor.col < self.scroll_left
            || self.cursor.col > self.scroll_right
        {
            return;
        }
        let saved_top = self.scroll_top;
        self.scroll_top = self.cursor.row;
        self.scroll_down_region(n.max(1));
        self.scroll_top = saved_top;
        self.cursor.col = self.scroll_left;
        self.wrap_pending = false;
    }

    pub(crate) fn delete_lines(&mut self, n: u16) {
        if self.cursor.row < self.scroll_top
            || self.cursor.row > self.scroll_bottom
            || self.cursor.col < self.scroll_left
            || self.cursor.col > self.scroll_right
        {
            return;
        }
        let saved_top = self.scroll_top;
        self.scroll_top = self.cursor.row;
        self.scroll_up_region(n.max(1));
        self.scroll_top = saved_top;
        self.cursor.col = self.scroll_left;
        self.wrap_pending = false;
    }
}
