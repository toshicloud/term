//! [`ToshiVtEngine`], the default [`VtEngine`]: the pure-Rust `toshi-vt` parser, grid, reflow, and
//! scrollback behind the engine seam, with panics in the emulator contained and every event queue
//! bounded.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;

use toshi_vt::encode::{PasteOptions, encode_paste_with_options};
use toshi_vt::{
    AgentState, Attr, Cell, FrameSnapshot, GraphemeCell, KeyMods, MouseButton, MouseEvent,
    MouseEventKind, MouseTracking, Osc7501Event, Rgb, Scrollback, Underline, VtParser, VtSink,
};

use crate::vt_engine::{
    CellGlyph, VtAgentStatus, VtCell, VtCellAttrs, VtColor, VtCursor, VtDirtyRows, VtEngine,
    VtEvent, VtMouseButton, VtMouseEvent, VtMouseKind, VtMouseModes, VtMouseTracking,
    VtViewportSnapshot, sanitize_paste_text,
};

/// Cap on queued, undrained events so a chatty child (bell or title spam) cannot grow memory
/// without bound.
const MAX_PENDING_EVENTS: usize = 1024;

/// The default terminal emulator engine provided by this crate.
pub type DefaultVtEngine = ToshiVtEngine;

/// Undrained events plus the last title reported, so a repeated title raises no event.
#[derive(Default)]
struct EventQueue {
    events: VecDeque<VtEvent>,
    last_title: String,
}

impl EventQueue {
    /// Queues `event`, dropping the oldest one once [`MAX_PENDING_EVENTS`] are waiting.
    fn push(&mut self, event: VtEvent) {
        if self.events.len() >= MAX_PENDING_EVENTS {
            self.events.pop_front();
        }
        self.events.push_back(event);
    }

    /// Queues a [`VtEvent::TitleChanged`] when the control-stripped `raw` title differs from the
    /// last one.
    fn note_title(&mut self, raw: &str) {
        let clean: String = raw.chars().filter(|c| !c.is_control()).collect();
        if clean != self.last_title {
            self.last_title.clone_from(&clean);
            self.push(VtEvent::TitleChanged(clean));
        }
    }
}

/// Forwards every parsed operation to the grid, recording the bell and title changes in stream
/// order.
///
/// `Scrollback` ignores BEL and reports no title callback, so the sink sees them here. DECSET 2026
/// (synchronized output) is not forwarded: the engine has no clock to release a held frame, and a
/// child that never ends the sync would otherwise freeze the pane.
struct EventSink<'a> {
    grid: &'a mut Scrollback,
    queue: &'a mut EventQueue,
}

impl VtSink for EventSink<'_> {
    fn print(&mut self, c: char) {
        VtSink::print(&mut *self.grid, c);
    }

    fn print_ascii(&mut self, bytes: &[u8]) {
        VtSink::print_ascii(&mut *self.grid, bytes);
    }

    fn print_utf8_run(&mut self, text: &str) {
        VtSink::print_utf8_run(&mut *self.grid, text);
    }

    fn execute(&mut self, byte: u8) {
        if byte == 0x07 {
            self.queue.push(VtEvent::Bell);
        }
        VtSink::execute(&mut *self.grid, byte);
    }

    fn csi(&mut self, params: &[i32], intermediates: &[u8], action: u8) {
        VtSink::csi(&mut *self.grid, params, intermediates, action);
    }

    fn csi_with_seps(
        &mut self,
        params: &[i32],
        colon_after: u16,
        intermediates: &[u8],
        action: u8,
    ) {
        VtSink::csi_with_seps(&mut *self.grid, params, colon_after, intermediates, action);
    }

    fn osc(&mut self, payload: &[u8]) {
        VtSink::osc(&mut *self.grid, payload);
        self.queue.note_title(self.grid.title());
    }

    fn osc_terminated(&mut self, payload: &[u8], bel: bool) {
        VtSink::osc_terminated(&mut *self.grid, payload, bel);
        self.queue.note_title(self.grid.title());
    }

    fn dcs(&mut self, payload: &[u8]) {
        VtSink::dcs(&mut *self.grid, payload);
    }

    fn esc(&mut self, intermediates: &[u8], byte: u8) {
        VtSink::esc(&mut *self.grid, intermediates, byte);
    }

    fn apc(&mut self, payload: &[u8]) {
        VtSink::apc(&mut *self.grid, payload);
    }

    fn end_synchronized_output(&mut self) {
        VtSink::end_synchronized_output(&mut *self.grid);
    }
}

#[inline]
fn grapheme_eq(a: &GraphemeCell, b: &GraphemeCell) -> bool {
    a.row == b.row && a.col == b.col && (Arc::ptr_eq(&a.text, &b.text) || a.text == b.text)
}

fn mark_dirty_grapheme_rows(prev: &[GraphemeCell], curr: &[GraphemeCell], dirty: &mut [bool]) {
    let mark = |dirty: &mut [bool], row: u16| {
        if let Some(f) = dirty.get_mut(usize::from(row)) {
            *f = true;
        }
    };
    if !prev.windows(2).all(|w| w[0].row <= w[1].row)
        || !curr.windows(2).all(|w| w[0].row <= w[1].row)
    {
        prev.iter().chain(curr).for_each(|g| mark(dirty, g.row));
        return;
    }
    let (mut i, mut j) = (0, 0);
    while i < prev.len() && j < curr.len() {
        let r = prev[i].row.min(curr[j].row);
        let pe = i + prev[i..].iter().take_while(|g| g.row == r).count();
        let ce = j + curr[j..].iter().take_while(|g| g.row == r).count();
        if pe - i != ce - j
            || !prev[i..pe]
                .iter()
                .zip(&curr[j..ce])
                .all(|(a, b)| grapheme_eq(a, b))
        {
            mark(dirty, r);
        }
        (i, j) = (pe, ce);
    }
    prev[i..]
        .iter()
        .chain(&curr[j..])
        .for_each(|g| mark(dirty, g.row));
}

/// Reusable scratch storage for `ToshiVtEngine::snapshot_viewport`.
struct SnapshotScratch {
    frame: FrameSnapshot,
    prev_raw: Vec<Cell>,
    prev_graphemes: Vec<GraphemeCell>,
    prev_cells: Vec<VtCell>,
    dirty_mask: Vec<bool>,
    prev_meta: (u16, u16, bool, usize),
    force_full_dirty: bool,
}

impl SnapshotScratch {
    fn new(cols: u16, rows: u16) -> Self {
        Self {
            frame: FrameSnapshot::empty(cols, rows),
            prev_raw: Vec::new(),
            prev_graphemes: Vec::new(),
            prev_cells: Vec::new(),
            dirty_mask: Vec::new(),
            prev_meta: (0, 0, false, 0),
            force_full_dirty: true,
        }
    }

    fn invalidate(&mut self) {
        self.force_full_dirty = true;
    }

    fn shrink_idle(&mut self) {
        self.frame = FrameSnapshot::empty(0, 0);
        self.prev_raw = Vec::new();
        self.prev_graphemes = Vec::new();
        self.prev_cells = Vec::new();
        self.dirty_mask = Vec::new();
        self.prev_meta = (0, 0, false, 0);
        self.force_full_dirty = true;
    }
}

/// [`VtEngine`] backed by `toshi-vt`: truecolor cells, full grapheme clusters, reflow on resize,
/// OSC 7501 agent status, and terminal query replies.
pub struct ToshiVtEngine {
    parser: VtParser,
    grid: Scrollback,
    cols: u16,
    rows: u16,
    scrollback_len: usize,
    queue: EventQueue,
    last_alt_screen: bool,
    last_bracketed_paste: bool,
    scratch: RefCell<SnapshotScratch>,
}

impl ToshiVtEngine {
    /// Creates an engine of `cols` x `rows` (zero clamps to one) with `scrollback_len` history
    /// rows.
    pub fn new(cols: u16, rows: u16, scrollback_len: usize) -> Self {
        let (cols, rows) = (cols.max(1), rows.max(1));
        Self {
            parser: VtParser::new(),
            grid: Scrollback::new(cols, rows, scrollback_len),
            cols,
            rows,
            scrollback_len,
            queue: EventQueue::default(),
            last_alt_screen: false,
            last_bracketed_paste: false,
            scratch: RefCell::new(SnapshotScratch::new(cols, rows)),
        }
    }

    /// Replaces the parser and grid with fresh ones at the current size, after the emulator
    /// panicked and may have left either half-updated. Mode changes the reset causes are queued by
    /// the next diff.
    fn recover(&mut self) {
        self.parser = VtParser::new();
        self.grid = Scrollback::new(self.cols, self.rows, self.scrollback_len);
        self.scratch.get_mut().invalidate();
    }

    /// Queues the agent status transitions and mode changes the last operation caused.
    fn queue_state_changes(&mut self) {
        for event in self.grid.take_agent_status_events() {
            self.queue
                .push(VtEvent::AgentStatus(map_agent_status(&event)));
        }
        let alt = self.grid.in_alt();
        if alt != self.last_alt_screen {
            self.last_alt_screen = alt;
            self.queue.push(VtEvent::AltScreenChanged(alt));
        }
        let paste = self.grid.bracketed_paste();
        if paste != self.last_bracketed_paste {
            self.last_bracketed_paste = paste;
            self.queue.push(VtEvent::BracketedPasteChanged(paste));
        }
    }

    /// The visible rows as text, trailing blanks trimmed from each.
    fn viewport_lines(&self) -> Vec<String> {
        (0..self.rows)
            .map(|row| self.grid.line_text(row).trim_end().to_owned())
            .collect()
    }
}

/// Maps an OSC 7501 transition to the status the pane shows; a cleared status reads as idle.
fn map_agent_status(event: &Osc7501Event) -> VtAgentStatus {
    match event.current.as_ref().map(|status| status.state) {
        Some(AgentState::Working) => VtAgentStatus::Working,
        Some(AgentState::Blocked | AgentState::Error) => VtAgentStatus::Blocked,
        Some(AgentState::Done) => VtAgentStatus::Ready,
        _ => VtAgentStatus::Idle,
    }
}

/// Maps a stored colour: the theme-default sentinels, then a palette index, else direct RGB.
fn map_color(color: Rgb, truecolor: bool) -> VtColor {
    if !truecolor {
        if color == Rgb::DEFAULT_FG || color == Rgb::DEFAULT_BG {
            return VtColor::Default;
        }
        if let Some(index) = color.ansi_index() {
            return VtColor::Indexed(index);
        }
    }
    VtColor::Rgb(color.r(), color.g(), color.b())
}

fn map_cell(cell: Cell) -> VtCell {
    let a = cell.attrs;
    let mut attrs = VtCellAttrs::empty();
    for (on, flag) in [
        (a.contains(Attr::BOLD), VtCellAttrs::BOLD),
        (a.contains(Attr::ITALIC), VtCellAttrs::ITALIC),
        (a.underline() != Underline::None, VtCellAttrs::UNDERLINE),
        (a.contains(Attr::INVERSE), VtCellAttrs::INVERSE),
        (a.contains(Attr::WIDE), VtCellAttrs::WIDE),
        (a.contains(Attr::WIDE_CONT), VtCellAttrs::WIDE_CONTINUATION),
    ] {
        if on {
            attrs = attrs.with(flag);
        }
    }
    let blank = cell.ch == u32::from(b' ') || cell.ch == 0;
    VtCell {
        symbol: if blank || a.contains(Attr::WIDE_CONT) {
            CellGlyph::empty()
        } else {
            CellGlyph::from_char(cell.glyph())
        },
        fg: map_color(cell.fg, a.contains(Attr::TRUECOLOR_FG)),
        bg: map_color(cell.bg, a.contains(Attr::TRUECOLOR_BG)),
        attrs,
    }
}

impl VtEngine for ToshiVtEngine {
    fn feed(&mut self, bytes: &[u8]) {
        let Self {
            parser,
            grid,
            queue,
            ..
        } = self;
        let fed = catch_unwind(AssertUnwindSafe(|| {
            parser.feed(bytes, &mut EventSink { grid, queue });
        }));
        if fed.is_err() {
            self.recover();
        }
        self.queue_state_changes();
    }

    fn drain_replies(&mut self) -> Vec<Vec<u8>> {
        // `Scrollback` bounds its own reply queue.
        self.grid.take_replies()
    }

    fn drain_events(&mut self) -> Vec<VtEvent> {
        self.queue.events.drain(..).collect()
    }

    fn resize(&mut self, cols: u16, rows: u16) {
        self.cols = cols.max(1);
        self.rows = rows.max(1);
        self.scratch.get_mut().invalidate();
        let (grid, cols, rows) = (&mut self.grid, self.cols, self.rows);
        if catch_unwind(AssertUnwindSafe(|| grid.resize(cols, rows))).is_err() {
            self.recover();
        }
        self.queue_state_changes();
    }

    fn size(&self) -> (u16, u16) {
        (self.cols, self.rows)
    }

    fn snapshot_viewport(&self) -> VtViewportSnapshot {
        let cursor = self.cursor();
        let mut guard = self.scratch.borrow_mut();
        // Invalidate before writing so an unwind leaves the next snapshot forced to `All`.
        let was_forced = std::mem::replace(&mut guard.force_full_dirty, true);
        self.grid.snapshot_viewport(&mut guard.frame);
        let SnapshotScratch {
            frame,
            prev_raw,
            prev_graphemes,
            prev_cells,
            dirty_mask,
            prev_meta,
            ..
        } = &mut *guard;
        let (cols, rows, alt_screen) = (frame.cols, frame.rows, frame.alt_screen);
        let scrollback = usize::try_from(frame.scroll_offset).unwrap_or(usize::MAX);
        let meta = (cols, rows, alt_screen, scrollback);
        let (stride, rows_n, total) = (
            usize::from(cols),
            usize::from(rows),
            usize::from(cols) * usize::from(rows),
        );
        let apply_g = |cells: &mut [VtCell], g: &GraphemeCell| {
            if g.row < rows
                && g.col < cols
                && let Some(cell) = cells.get_mut(usize::from(g.row) * stride + usize::from(g.col))
            {
                cell.symbol = CellGlyph::from(g.text.as_ref());
            }
        };
        let dirty = if was_forced
            || *prev_meta != meta
            || prev_cells.len() != total
            || prev_raw.len() != frame.cells.len()
        {
            prev_cells.clear();
            let fill = frame.cells.len().min(total);
            prev_cells.extend(frame.cells[..fill].iter().copied().map(map_cell));
            prev_cells.resize(total, VtCell::default());
            for g in &frame.graphemes {
                apply_g(prev_cells, g);
            }
            prev_graphemes.clone_from(&frame.graphemes);
            prev_raw.clone_from(&frame.cells);
            VtDirtyRows::All
        } else {
            dirty_mask.clear();
            dirty_mask.resize(rows_n, false);
            let mut raw_changed = false;
            for (r, flag) in dirty_mask.iter_mut().enumerate() {
                let (a, b) = (r * stride, r * stride + stride);
                if prev_raw.get(a..b).unwrap_or(&[]) != frame.cells.get(a..b).unwrap_or(&[]) {
                    (*flag, raw_changed) = (true, true);
                }
            }
            let g_diff = prev_graphemes.len() != frame.graphemes.len()
                || !prev_graphemes
                    .iter()
                    .zip(&frame.graphemes)
                    .all(|(a, b)| grapheme_eq(a, b));
            if g_diff {
                mark_dirty_grapheme_rows(prev_graphemes, &frame.graphemes, dirty_mask);
            }
            let n_dirty = dirty_mask.iter().filter(|&&d| d).count();
            if n_dirty == 0 {
                if g_diff {
                    prev_graphemes.clone_from(&frame.graphemes);
                }
                VtDirtyRows::None
            } else {
                let mut changed = if n_dirty == rows_n {
                    Vec::new()
                } else {
                    Vec::with_capacity(n_dirty)
                };
                for (r, &is_dirty) in dirty_mask.iter().enumerate() {
                    if !is_dirty {
                        continue;
                    }
                    let (a, b) = (r * stride, r * stride + stride);
                    for (off, dst) in prev_cells[a..b].iter_mut().enumerate() {
                        *dst = frame
                            .cells
                            .get(a + off)
                            .copied()
                            .map(map_cell)
                            .unwrap_or_default();
                    }
                    if raw_changed && let Some(src) = frame.cells.get(a..b) {
                        prev_raw[a..b].copy_from_slice(src);
                    }
                    if n_dirty < rows_n {
                        changed.push(r as u16);
                    }
                }
                for g in &frame.graphemes {
                    if dirty_mask.get(usize::from(g.row)).copied().unwrap_or(false) {
                        apply_g(prev_cells, g);
                    }
                }
                if g_diff {
                    prev_graphemes.clone_from(&frame.graphemes);
                }
                if n_dirty == rows_n {
                    VtDirtyRows::All
                } else {
                    VtDirtyRows::Rows(changed)
                }
            }
        };
        *prev_meta = meta;
        let cells = prev_cells.clone();
        guard.force_full_dirty = false;
        VtViewportSnapshot {
            rows,
            cols,
            cells,
            cursor,
            dirty,
            in_alt_screen: alt_screen,
            scrollback,
        }
    }

    fn tail_lines(&self, max_lines: usize) -> Vec<String> {
        let mut lines = self.viewport_lines();
        while lines.last().is_some_and(String::is_empty) {
            lines.pop();
        }
        let start = lines.len().saturating_sub(max_lines);
        lines.split_off(start)
    }

    fn in_alt_screen(&self) -> bool {
        self.grid.in_alt()
    }

    fn bracketed_paste(&self) -> bool {
        self.grid.bracketed_paste()
    }

    fn cursor(&self) -> VtCursor {
        let cursor = self.grid.cursor();
        VtCursor {
            row: cursor.row,
            col: cursor.col,
            visible: cursor.visible,
        }
    }

    /// Strips escapes, controls, and bare `\r` with [`sanitize_paste_text`], then lets `toshi-vt`
    /// drop any 7-bit or 8-bit paste marker and wrap the text when bracketed paste is on.
    fn encode_paste(&self, text: &str) -> Vec<u8> {
        let mut opts = PasteOptions::default();
        opts.bracketed = self.bracketed_paste();
        opts.wrap_empty = true;
        encode_paste_with_options(&sanitize_paste_text(text), opts)
    }

    fn scrollback(&self) -> usize {
        usize::try_from(self.grid.scroll_offset()).unwrap_or(usize::MAX)
    }

    fn set_scrollback(&mut self, rows: usize) {
        let target = i32::try_from(rows).unwrap_or(i32::MAX);
        let current = i32::try_from(self.grid.scroll_offset()).unwrap_or(i32::MAX);
        self.grid.scroll_view(target.saturating_sub(current));
    }

    fn contents(&self) -> String {
        self.viewport_lines()
            .join("\n")
            .trim_end_matches('\n')
            .to_owned()
    }

    fn mouse_modes(&self) -> VtMouseModes {
        let modes = self.grid.input_modes();
        VtMouseModes {
            tracking: match modes.mouse_tracking {
                MouseTracking::PressRelease => VtMouseTracking::Normal,
                MouseTracking::ButtonMotion => VtMouseTracking::ButtonEvent,
                MouseTracking::AnyMotion => VtMouseTracking::AnyEvent,
                _ => VtMouseTracking::None,
            },
            sgr: modes.mouse_sgr,
            sgr_pixels: self.grid.mouse_sgr_pixels(),
            alt_screen: self.grid.in_alt(),
            alt_scroll: self.grid.alternate_scroll(),
            focus_events: modes.focus_reporting,
        }
    }

    fn encode_mouse(&self, event: VtMouseEvent) -> Option<Vec<u8>> {
        let modes = self.grid.input_modes();
        if modes.mouse_tracking == MouseTracking::Off {
            return None;
        }
        let button = match event.button {
            VtMouseButton::Left => Some(MouseButton::Left),
            VtMouseButton::Middle => Some(MouseButton::Middle),
            VtMouseButton::Right => Some(MouseButton::Right),
            VtMouseButton::WheelUp | VtMouseButton::WheelDown | VtMouseButton::None => None,
        };
        let kind = match (event.button, event.kind, button) {
            (VtMouseButton::WheelUp, _, _) => MouseEventKind::Wheel {
                horizontal: 0,
                vertical: 1,
            },
            (VtMouseButton::WheelDown, _, _) => MouseEventKind::Wheel {
                horizontal: 0,
                vertical: -1,
            },
            (_, VtMouseKind::Down, Some(b)) => MouseEventKind::Press(b),
            (_, VtMouseKind::Up, Some(b)) => MouseEventKind::Release(b),
            (_, VtMouseKind::Drag, Some(b)) => MouseEventKind::Move { held: Some(b) },
            (_, VtMouseKind::Move, held) => MouseEventKind::Move { held },
            _ => return None,
        };
        let ev = MouseEvent {
            kind,
            col: event.col,
            row: event.row,
            mods: KeyMods {
                ctrl: event.ctrl,
                alt: event.alt,
                shift: event.shift,
                ..KeyMods::default()
            },
        };
        toshi_vt::encode_mouse(
            &ev,
            modes.mouse_tracking,
            modes.mouse_sgr,
            self.grid.mouse_sgr_pixels(),
            None,
        )
    }

    fn shrink_idle(&mut self) {
        self.scratch.borrow_mut().shrink_idle();
        self.grid.compact();
        self.queue.events.shrink_to_fit();
    }
}

#[cfg(test)]
#[path = "toshi_vt_engine_tests.rs"]
mod tests;
