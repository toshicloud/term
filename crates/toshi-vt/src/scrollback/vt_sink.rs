//! `VtSink` implementation: the parser-facing escape sequence dispatch.

use crate::{Attr, Cell, FrameSnapshot, PaneProgress, ProgressState, VtSink};

use crate::dirty::DirtyTracker;
use crate::scrollback::charset::{Charset, Slot};
use crate::scrollback::sgr::param;
use crate::scrollback::{MAX_CWD_BYTES, MAX_TITLE_BYTES, Scrollback, truncate_utf8};

impl VtSink for Scrollback {
    fn print(&mut self, c: char) {
        let c = self.charset_mut().map_char(c);
        self.put_char(c);
    }

    fn print_utf8_run(&mut self, text: &str) {
        // Plain ASCII charset: no per-glyph remap (DEC special maps non-ASCII to
        // a space, and a single shift is consumed by one glyph), so go straight
        // to placement; `put_char` rejects joins without allocating.
        if !self.charset().is_plain_ascii() {
            for c in text.chars() {
                self.print(c);
            }
            return;
        }
        for c in text.chars() {
            self.put_char(c);
        }
    }

    fn print_ascii(&mut self, bytes: &[u8]) {
        // Row-at-a-time: write a whole remainder-of-line in one slice loop.
        if bytes.is_empty() {
            return;
        }
        // IRM must insert per glyph; keep the bulk overwrite path for normal print.
        if self.insert_mode || !self.charset().is_plain_ascii() {
            for &b in bytes {
                let c = self.charset_mut().map_byte(b);
                self.put_char(c);
            }
            return;
        }
        let fg = self.pen.fg;
        let bg = self.pen.bg;
        let mut attrs = self.pen.attrs;
        if self.protected_write {
            attrs.insert(Attr::PROTECTED);
        }
        let hyperlink = self.hyperlink.clone();
        let underline = self.pen.underline;
        let first_row = self.cursor.row;
        let mut i = 0;
        while i < bytes.len() {
            if self.wrap_pending && self.wrap {
                self.soft_wrap();
            }
            self.wrap_pending = false;
            let col = self.cursor.col as usize;
            let row = self.cursor.row as usize;
            let right_limit = self.right_limit() as usize;
            let room = right_limit.saturating_sub(col);
            if room == 0 {
                if self.wrap {
                    self.soft_wrap();
                    continue;
                }
                break;
            }
            let take = room.min(bytes.len() - i);
            let blank = self.pen.cell_space();
            if let Some(dst) = self.vis_row_mut(row) {
                dst.prepare_overwrite(col..col + take, blank);
                if let Some(link) = &hyperlink {
                    for c in col..col + take {
                        dst.links.insert(c, link.clone());
                    }
                }
                if let Some(color) = underline {
                    for c in col..col + take {
                        dst.underline.insert(c, color);
                    }
                }
                dst.used = dst.used.max(col + take);
                let cells = &mut dst.cells;
                let n = take.min(cells.len().saturating_sub(col));
                for (cell, &b) in cells[col..col + n].iter_mut().zip(&bytes[i..i + n]) {
                    *cell = Cell {
                        ch: b as u32,
                        fg,
                        bg,
                        attrs,
                    };
                }
            }
            i += take;
            self.cursor.col = (col + take) as u16;
            if self.cursor.col as usize >= right_limit {
                if self.wrap {
                    self.cursor.col = (right_limit as u16).saturating_sub(1);
                    self.wrap_pending = true;
                } else {
                    self.cursor.col = (right_limit as u16).saturating_sub(1);
                }
            }
        }
        self.keep_live_follow();
        self.mark_rows_dirty(first_row, self.cursor.row.max(first_row).saturating_add(1));
    }

    fn execute(&mut self, byte: u8) {
        match byte {
            b'\n' | 0x0B | 0x0C => {
                self.line_feed();
                if self.lnm {
                    self.carriage_return();
                }
            }
            b'\r' => self.carriage_return(),
            0x08 => self.backspace(),
            b'\t' => self.tab(),
            0x07 => {}
            0x0E => self.charset_mut().invoke_gl(Slot::G1, false),
            0x0F => self.charset_mut().invoke_gl(Slot::G0, false),
            _ => {}
        }
    }

    fn csi_with_seps(
        &mut self,
        params: &[i32],
        colon_after: u16,
        intermediates: &[u8],
        action: u8,
    ) {
        if action == b'm' && intermediates.is_empty() {
            self.apply_sgr(params, colon_after);
            return;
        }
        self.csi(params, intermediates, action);
    }

    fn csi(&mut self, params: &[i32], intermediates: &[u8], action: u8) {
        match action {
            b'A' => {
                let n = param(params, 0, 1) as u16;
                self.cursor_up(n);
            }
            b'B' => {
                let n = param(params, 0, 1) as u16;
                self.cursor_down(n);
            }
            b'e' => {
                let n = param(params, 0, 1) as u16;
                self.cursor.row = self.cursor.row.saturating_add(n);
                self.wrap_pending = false;
                self.clamp_cursor();
            }
            b'C' | b'a' => {
                // Ghostty cursorRight: bound from PRE-move position.
                let n = param(params, 0, 1).max(1) as u16;
                self.wrap_pending = false;
                let max_move = if self.cursor.col <= self.scroll_right {
                    self.scroll_right.saturating_sub(self.cursor.col)
                } else {
                    self.cols.saturating_sub(1).saturating_sub(self.cursor.col)
                };
                self.cursor.col = self.cursor.col.saturating_add(n.min(max_move));
            }
            b'D' => {
                // Ghostty no-wrap CUB: no invented left-margin clamp.
                let n = param(params, 0, 1).max(1) as u16;
                self.wrap_pending = false;
                self.cursor.col = self.cursor.col.saturating_sub(n);
            }
            b'E' => {
                let n = param(params, 0, 1) as u16;
                self.cursor.row = self.cursor.row.saturating_add(n);
                self.cursor.col = self.scroll_left;
                self.clamp_cursor();
            }
            b'F' => {
                let n = param(params, 0, 1) as u16;
                self.cursor.row = self.cursor.row.saturating_sub(n);
                self.cursor.col = self.scroll_left;
                self.clamp_cursor();
            }
            b'G' | b'`' => {
                let n = param(params, 0, 1).max(1) as u16;
                // Keep absolute row; column is origin-relative when DECOM is on.
                let row_1 = if self.origin {
                    self.cursor
                        .row
                        .saturating_sub(self.scroll_top)
                        .saturating_add(1)
                } else {
                    self.cursor.row.saturating_add(1)
                };
                self.set_cursor_pos(row_1, n);
            }
            b'H' | b'f' => {
                let r = param(params, 0, 1).max(1) as u16;
                let c = param(params, 1, 1).max(1) as u16;
                self.set_cursor_pos(r, c);
            }
            b'J' => {
                let selective = match intermediates {
                    [] => Some(false),
                    [b'?'] => Some(true),
                    _ => None,
                };
                let Some(selective) = selective else {
                    return;
                };
                // Ghostty stream.zig: zero or one param only.
                if params.len() > 1 {
                    return;
                }
                self.erase_in_display(params.first().copied().unwrap_or(0), selective);
            }
            b'K' => {
                let selective = match intermediates {
                    [] => Some(false),
                    [b'?'] => Some(true),
                    _ => None,
                };
                let Some(selective) = selective else {
                    return;
                };
                if params.len() > 1 {
                    return;
                }
                self.erase_in_line(params.first().copied().unwrap_or(0), selective);
            }
            // CHT / CBT / TBC.
            b'I' if intermediates.is_empty() => {
                self.cursor_tab_forward(param(params, 0, 1).clamp(1, i32::from(u16::MAX)) as u16)
            }
            b'Z' if intermediates.is_empty() => {
                self.cursor_tab_backward(param(params, 0, 1).clamp(1, i32::from(u16::MAX)) as u16)
            }
            b'g' if intermediates.is_empty() && params.len() <= 1 => {
                self.clear_tab_stops(params.first().copied().unwrap_or(0));
            }
            b'X' => self.erase_chars(param(params, 0, 1).max(1) as usize),
            b'L' => self.insert_lines(param(params, 0, 1) as u16),
            b'M' => self.delete_lines(param(params, 0, 1) as u16),
            b'P' => self.delete_chars(param(params, 0, 1) as u16),
            b'@' => self.insert_chars(param(params, 0, 1) as u16),
            b'S' => self.scroll_up_region(param(params, 0, 1) as u16),
            b'T' => self.scroll_down_region(param(params, 0, 1) as u16),
            b'd' => {
                let r = param(params, 0, 1).max(1) as u16;
                // Keep physical column: pass origin-relative col, not physical+1.
                let col_1 = if self.origin {
                    self.cursor
                        .col
                        .saturating_sub(self.scroll_left)
                        .saturating_add(1)
                } else {
                    self.cursor.col.saturating_add(1)
                };
                self.set_cursor_pos(r, col_1);
            }
            // XTRESTORE — `CSI ? Pm r` (non-private `CSI r` stays DECSTBM).
            b'r' if intermediates == b"?" => self.xtrestore(params),
            b'r' => {
                let top = param(params, 0, 1).max(1) as u16;
                let bot = param(params, 1, self.rows as i32).max(1) as u16;
                self.scroll_top = top.saturating_sub(1).min(self.rows.saturating_sub(1));
                self.scroll_bottom = bot.saturating_sub(1).min(self.rows.saturating_sub(1));
                if self.scroll_bottom < self.scroll_top {
                    self.scroll_bottom = self.rows.saturating_sub(1);
                }
                self.set_cursor_pos(1, 1);
            }
            // XTSAVE — `CSI ? Pm s` (non-private `CSI s` is DECSLRM / SCOSC).
            b's' if intermediates == b"?" => self.xtsave(params),
            // DECSLRM / ANSI SCOSC — Ghostty stream.zig 's' + stream_handler ambiguous.
            b's' if intermediates.is_empty() => {
                if params.len() > 2 {
                    // Invalid arity: ignore (do not partially apply).
                } else if params.is_empty() {
                    if self.lr_margin {
                        self.set_left_right_margin(0, 0);
                    } else {
                        self.save_cursor();
                    }
                } else {
                    self.set_left_right_margin(
                        param(params, 0, 1),
                        param(params, 1, self.cols as i32),
                    );
                }
            }
            b'm' => {
                // Ghostty stream.zig L1407-1484: empty intermediates → SGR;
                // CSI > 4 m is modifyOtherKeys, not underline.
                if intermediates.is_empty() {
                    self.apply_sgr(params, 0);
                }
            }
            b'h' => self.set_mode(params, intermediates, true),
            b'l' => self.set_mode(params, intermediates, false),
            b'n' => self.device_status(params, intermediates),
            b'c' => self.device_attrs(intermediates),
            // DECRQM — Ghostty stream.zig / stream_handler requestMode.
            b'p' => self.request_mode(params, intermediates),
            // SCORC: bare `CSI u` restores the saved cursor.
            b'u' if intermediates.is_empty() && params.is_empty() => self.restore_cursor(),
            b'u' => {
                let mode = &mut self.keyboard[usize::from(self.in_alt)];
                let flags = params.first().copied().unwrap_or(0) as u8 & 0b11111;
                match intermediates.first() {
                    Some(b'?') => self
                        .replies
                        .push(format!("\x1b[?{}u", mode.flags).into_bytes()),
                    Some(b'>') => mode.push(flags),
                    Some(b'<') => mode.pop(params.first().copied().unwrap_or(1).max(0) as usize),
                    Some(b'=') => match param(params, 1, 1) {
                        1 => mode.flags = flags,
                        2 => mode.flags |= flags,
                        3 => mode.flags &= !flags,
                        _ => {}
                    },
                    _ => {}
                }
            }
            b't' => match params.first().copied() {
                Some(14) => self.replies.push(
                    format!(
                        "\x1b[4;{};{}t",
                        u32::from(self.rows) * self.cell_pixels.1,
                        u32::from(self.cols) * self.cell_pixels.0
                    )
                    .into_bytes(),
                ),
                Some(16) => self.replies.push(
                    format!("\x1b[6;{};{}t", self.cell_pixels.1, self.cell_pixels.0).into_bytes(),
                ),
                Some(18) => self
                    .replies
                    .push(format!("\x1b[8;{};{}t", self.rows, self.cols).into_bytes()),
                _ => {}
            },
            b'q' if intermediates == b">" => self
                .replies
                .push(format!("\x1bP>|trex {}\x1b\\", env!("CARGO_PKG_VERSION")).into_bytes()),
            // DECSCUSR — Ghostty stream.zig CSI " " q (SPACE intermediate).
            b'q' if intermediates == b" " => self.set_cursor_style_req(params),
            // DECSCA — Ghostty stream.zig CSI " q
            b'q' if intermediates == b"\"" => {
                let mode = match params.len() {
                    0 => Some(false),
                    1 => match params[0] {
                        0 | 2 => Some(false),
                        1 => Some(true),
                        _ => None,
                    },
                    _ => None,
                };
                if let Some(on) = mode {
                    self.protected_write = on;
                }
            }
            _ => {}
        }
    }

    fn osc(&mut self, payload: &[u8]) {
        if payload == b"7501" || payload.starts_with(b"7501;") {
            self.osc_7501(payload.get(5..).unwrap_or_default());
            return;
        }
        if self.osc_protocol(payload) {
            return;
        }
        if payload.starts_with(b"0;") || payload.starts_with(b"2;") {
            if let Ok(s) = std::str::from_utf8(&payload[2..]) {
                let mut title = s.to_string();
                truncate_utf8(&mut title, MAX_TITLE_BYTES);
                self.title = title;
            }
            return;
        }
        if payload.starts_with(b"7;") {
            if let Ok(s) = std::str::from_utf8(&payload[2..]) {
                let mut cwd = osc7_path(s);
                truncate_utf8(&mut cwd, MAX_CWD_BYTES);
                self.cwd = cwd;
            }
            return;
        }
        if payload == b"9;4" || payload.starts_with(b"9;4;") {
            if let Ok(s) = std::str::from_utf8(payload) {
                self.progress = parse_progress(s.strip_prefix("9;4").unwrap_or(""), self.progress);
            }
            return;
        }
        if payload.starts_with(b"9;") {
            if let Ok(s) = std::str::from_utf8(&payload[2..]) {
                self.notifications.push(("Trex".into(), s.to_string()));
            }
            return;
        }
        if payload.starts_with(b"777;") {
            if let Ok(s) = std::str::from_utf8(&payload[4..]) {
                let body = s.strip_prefix("notify;").unwrap_or(s);
                self.notifications.push(split_notification(body));
            }
            return;
        }
        if payload.starts_with(b"133;") {
            self.osc133(&payload[4..]);
        }
    }

    fn osc_terminated(&mut self, payload: &[u8], bel: bool) {
        self.osc_bel = bel;
        self.osc(payload);
        self.osc_bel = false;
    }

    fn dcs(&mut self, payload: &[u8]) {
        // DECRQSS (`$q`) and XTGETTCAP (`+q`); see `dcs.rs`.
        self.handle_dcs(payload);
    }

    fn apc(&mut self, payload: &[u8]) {
        let row = self.cursor.row as i32
            + if self.in_alt {
                0
            } else {
                self.history.len() as i32
            };
        self.graphics
            .set_viewport(self.view_start() as i32, self.rows, self.cell_pixels);
        let (replies, advance) =
            self.graphics
                .handle_apc(payload, self.cursor.col, row, self.in_alt);
        self.replies.extend(replies);
        if let Some(image) = advance {
            let (cols, rows) = image.cell_extent(self.cell_pixels.0, self.cell_pixels.1);
            for _ in 1..rows {
                self.index_down();
            }
            self.cursor.col =
                (u32::from(self.cursor.col) + cols).min(u32::from(self.cols - 1)) as u16;
            self.wrap_pending = false;
        }
        self.mark_full_dirty();
    }

    fn esc(&mut self, intermediates: &[u8], byte: u8) {
        if intermediates.len() == 1 {
            let slot = match intermediates[0] {
                b'(' => Slot::G0,
                b')' => Slot::G1,
                b'*' => Slot::G2,
                b'+' => Slot::G3,
                _ => return,
            };
            let set = match byte {
                b'B' => Charset::Ascii,
                b'0' => Charset::DecSpecial,
                _ => return,
            };
            self.charset_mut().designate(slot, set);
            return;
        }
        if !intermediates.is_empty() {
            return;
        }
        match byte {
            b'7' => self.save_cursor(),
            b'8' => self.restore_cursor(),
            b'H' => self.set_tab_stop(),
            b'c' => {
                let cols = self.cols;
                let rows = self.rows;
                let limit = self.scrollback_limit;
                let palette = self.base_palette;
                let policy = self.clipboard_policy;
                let cell_pixels = self.cell_pixels;
                let default_shape = self.default_cursor_shape;
                let default_blink = self.default_cursor_blink;
                let scheme_dark = self.color_scheme_dark;
                // Host resource limits, not application state: survive RIS.
                let graphics_policy = self.graphics.policy().clone();
                // The generation is monotonic: equal generations mean equal
                // content, so RIS must not rewind it.
                let mut tracker = std::mem::replace(&mut self.dirty_tracker, DirtyTracker::new(0));
                *self = Self::new_inner(cols, rows, limit, self.pool.clone());
                tracker.reset_preserving_generation(rows);
                self.dirty_tracker = tracker;
                self.dirty = true;
                self.base_palette = palette;
                self.clipboard_policy = policy;
                self.cell_pixels = cell_pixels;
                self.default_cursor_shape = default_shape;
                self.default_cursor_blink = default_blink;
                // Host property, not application state: survives RIS.
                self.color_scheme_dark = scheme_dark;
                self.graphics.set_policy(graphics_policy);
                self.cursor.shape = default_shape;
                self.cursor_blink = default_blink;
                self.using_default_cursor = true;
            }
            b'D' => self.index_down(),
            b'E' => {
                self.carriage_return();
                self.line_feed();
            }
            b'M' => self.reverse_index(),
            b'n' => self.charset_mut().invoke_gl(Slot::G2, false),
            b'o' => self.charset_mut().invoke_gl(Slot::G3, false),
            b'N' => self.charset_mut().invoke_gl(Slot::G2, true),
            b'O' => self.charset_mut().invoke_gl(Slot::G3, true),
            _ => {}
        }
    }

    fn begin_synchronized_output(&mut self) {
        if self.sync.is_held() {
            return;
        }
        let mut held = FrameSnapshot::empty(self.cols, self.rows);
        self.write_live_viewport(&mut held);
        self.sync.begin(|| held);
    }

    fn end_synchronized_output(&mut self) {
        self.sync.end();
        // A consumer may have taken the dirty state while the held snapshot was
        // shown; releasing the hold reveals the live frame, which must repaint.
        self.mark_full_dirty();
    }
}

/// Parse the tail of `OSC 9;4` (`""` or `;<state>[;<pct>]`). Unknown states
/// leave `current` untouched; state 0 (or a bare `OSC 9;4`) clears.
fn parse_progress(rest: &str, current: Option<PaneProgress>) -> Option<PaneProgress> {
    let mut parts = rest.strip_prefix(';').unwrap_or("").split(';');
    let state = parts.next().unwrap_or("");
    let mut percent = || {
        parts
            .next()
            .and_then(|p| p.trim().parse::<u32>().ok())
            .map(|p| p.min(100) as u8)
    };
    match state.trim() {
        "" | "0" => None,
        "1" => Some(PaneProgress {
            state: ProgressState::Normal,
            percent: Some(percent().unwrap_or(0)),
        }),
        "2" => Some(PaneProgress {
            state: ProgressState::Error,
            percent: percent(),
        }),
        "3" => Some(PaneProgress {
            state: ProgressState::Indeterminate,
            percent: None,
        }),
        "4" => Some(PaneProgress {
            state: ProgressState::Paused,
            percent: percent(),
        }),
        _ => current,
    }
}

impl Scrollback {
    /// OSC 7501 agent status. `body` is the payload after `7501;`.
    fn osc_7501(&mut self, body: &[u8]) {
        let Ok(body) = std::str::from_utf8(body) else {
            return;
        };
        match crate::parse_osc_7501(body) {
            Some(crate::Osc7501Command::Set(status)) => {
                if self.agent_status.as_ref() != Some(&status) {
                    self.agent_status_events.push(crate::Osc7501Event {
                        previous: self.agent_status.clone(),
                        current: Some(status.clone()),
                    });
                    self.agent_status = Some(status);
                }
            }
            Some(crate::Osc7501Command::Clear) => {
                if self.agent_status.is_some() {
                    self.agent_status_events.push(crate::Osc7501Event {
                        previous: self.agent_status.take(),
                        current: None,
                    });
                }
            }
            Some(crate::Osc7501Command::Query) => {
                let reply = crate::format_osc_7501_reply(self.agent_status.as_ref(), self.osc_bel);
                self.replies.push(reply);
            }
            _ => {}
        }
    }
}

/// Split `OSC 777;notify;<title>;<body>` payload (after `notify;`) into/// `(title, body)`. Falls back to the `Trex` title when it is empty or there
/// is no `;` separator.
fn split_notification(rest: &str) -> (String, String) {
    match rest.split_once(';') {
        Some((title, body)) if !title.is_empty() => (title.to_string(), body.to_string()),
        Some((_, body)) => ("Trex".to_string(), body.to_string()),
        None => ("Trex".to_string(), rest.to_string()),
    }
}

/// Decode `%XX` escapes as UTF-8. Invalid or truncated escapes, and byte
/// sequences that are not valid UTF-8, are kept verbatim.
fn percent_decode(s: &str) -> String {
    fn hex(b: u8) -> Option<u8> {
        (b as char).to_digit(16).map(|d| d as u8)
    }
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(h), Some(l)) = (hex(bytes[i + 1]), hex(bytes[i + 2]))
        {
            out.push(h << 4 | l);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).unwrap_or_else(|_| s.to_string())
}

pub(crate) fn osc7_path(s: &str) -> String {
    let s = s.strip_prefix("file://").unwrap_or(s);
    if let Some(idx) = s.find('/')
        && (s[..idx].contains('.')
            || s[..idx]
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-'))
    {
        return percent_decode(&s[idx..]);
    }
    percent_decode(s)
}
