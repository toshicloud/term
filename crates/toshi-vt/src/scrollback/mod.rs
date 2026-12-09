//! Pooled grid + scrollback.
//!
//! Rows are recycled through a free list (local and optional process-wide
//! [`SharedRowPool`]) so tab create/clear/resize does not hammer the allocator.
//! History is a `VecDeque` so overflowing scrollback is O(1), not O(n).
//! Inactive tabs can `compact()` unused capacity.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

mod api;

mod blocks;
mod charset;
mod chunk;
mod dcs;
mod graphics;
mod grid_ops;
mod history;
mod impl_scroll;
mod impl_state;

mod placeholder;
mod protocol;
mod reflow;
mod row;
mod search;
mod sgr;
mod sync;
mod tabstops;
mod vt_sink;

use crate::{
    Attr, Cell, CommandBlock, CursorShape, CursorState, FrameSnapshot, HistoryLine, InputModes,
    MouseTracking, PromptMark, SearchHit, SearchRows, SearchSpan, TailLines, VtSink,
};
use crate::{GridPosition, SelectionRange};

use crate::dirty::{DirtyState, DirtyTracker};
use crate::scrollback::blocks::{
    OpenBlock, PromptRedraw, SemanticContent, bump_block_from, bump_open_from, redact_secrets,
    shift_block_rows, shift_open_rows, sync_block_rows,
};
use crate::scrollback::charset::CharsetState;
use crate::scrollback::chunk::ChunkCaps;
pub use crate::scrollback::graphics::GraphicsPolicy;
use crate::scrollback::graphics::GraphicsStore;
use crate::scrollback::grid_ops::{cap_history_bytes, shift_rows_up};
use crate::scrollback::history::HistoryStore;
pub use crate::scrollback::protocol::{OscCommand, parse_osc};
use crate::scrollback::row::Row;
use crate::scrollback::search::{export_search_row, search_grid};
use crate::scrollback::sgr::{Pen, param};
pub use crate::scrollback::sgr::{SgrAttr, parse_sgr, parse_sgr_with_seps};
use crate::scrollback::sync::SyncPresentation;
pub use crate::scrollback::tabstops::Tabstops;

/// Process-wide recycled rows. Every tab in a Trex process can share this so
/// N tabs do not keep N independent allocator heaps of dead lines.
/// Upper bound for the per-scrollback screen/history buffer reuse pools.
const BUF_POOL_CAP: usize = 64;
/// Total capacity budget (bytes of cell storage) per reuse pool.
const BUF_POOL_BYTES: usize = 256 * 1024;
/// Accepted capacity overshoot when reusing a pooled compact buffer.
const COMPACT_BUF_SLACK: usize = 16;

fn pool_bytes(bufs: &[Vec<Cell>]) -> usize {
    bufs.iter().map(|b| b.capacity() * size_of::<Cell>()).sum()
}

fn full_pool_bytes(bufs: &[(Vec<Cell>, usize, Option<Cell>)]) -> usize {
    bufs.iter()
        .map(|(b, _, _)| b.capacity() * size_of::<Cell>())
        .sum()
}

/// Free list of recycled rows that several terminals can share.
pub struct SharedRowPool {
    free: Mutex<Vec<Row>>,
    cap: usize,
}

impl SharedRowPool {
    /// Creates an empty shared pool.
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            free: Mutex::new(Vec::with_capacity(512)),
            cap: 8192,
        })
    }

    fn take(&self) -> Option<Row> {
        let mut g = self.free.lock().ok()?;
        g.pop()
    }

    fn give(&self, row: Row) {
        if let Ok(mut g) = self.free.lock()
            && g.len() < self.cap
        {
            g.push(row);
        }
    }
}

/// Ghostty `Terminal.SwitchScreenMode`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum SwitchScreenMode {
    Legacy47,
    Opt1047,
    Opt1049,
}

/// Live cursor/pen/wrap for the inactive screen (not DECSC, not reflow).
#[derive(Clone, Copy, Default)]
struct LiveScreen {
    cursor: CursorState,
    pen: Pen,
    wrap_pending: bool,
    /// DEC DECSCA write-protect flag (not an SGR attr).
    protected_write: bool,
}

/// Ghostty `SavedCursor` including DEC protected write flag.
#[derive(Clone, Copy, Default)]
struct SavedCursor {
    cursor: CursorState,
    pen: Pen,
    wrap_pending: bool,
    origin: bool,
    charset: CharsetState,
    protected_write: bool,
}

#[derive(Default)]
struct KeyboardMode {
    flags: u8,
    saved: Vec<u8>,
}

impl KeyboardMode {
    fn push(&mut self, flags: u8) {
        if self.saved.len() == 32 {
            self.saved.remove(0);
        }
        self.saved.push(self.flags);
        self.flags = flags;
    }

    fn pop(&mut self, count: usize) {
        if count == 0 {
            return;
        }
        let index = self.saved.len().checked_sub(count);
        self.flags = index.and_then(|i| self.saved.get(i)).copied().unwrap_or(0);
        self.saved.truncate(index.unwrap_or(0));
    }
}

/// Rows at the history tail that auto-packing keeps raw.
pub(super) const AUTO_PACK_HOT_TAIL_ROWS: u32 = 4096;
/// Auto-packing runs once per this many committed history rows.
pub(super) const AUTO_PACK_EVERY_ROWS: u64 = 256;
/// Chunks inspected per bounded pack eligibility step.
pub(super) const AUTO_PACK_MAX_INSPECT: usize = 64;
/// Rows at the history tail that explicit cold packing keeps raw.
pub(super) const PACK_HOT_TAIL_ROWS: u32 = 256;
/// Maximum queued PTY replies between drains.
pub(super) const MAX_REPLIES: usize = 64;
/// Maximum total bytes of queued PTY replies between drains.
pub(super) const MAX_REPLY_BYTES: usize = 64 * 1024;
/// Maximum queued side-channel events (notifications, effects, host events,
/// agent status events) between drains.
pub(super) const MAX_SIDE_EVENTS: usize = 128;
/// Maximum stored terminal title length in bytes.
pub(super) const MAX_TITLE_BYTES: usize = 4096;
/// Maximum stored working directory length in bytes.
pub(super) const MAX_CWD_BYTES: usize = 4096;

/// PTY reply queue bounded by item count and total bytes. Once full, new
/// replies are dropped so earlier replies keep their wire order.
#[derive(Debug, Default)]
pub(super) struct BoundedReplies {
    items: Vec<Vec<u8>>,
    total_bytes: usize,
}

impl BoundedReplies {
    pub(super) fn push(&mut self, reply: Vec<u8>) {
        if self.items.len() >= MAX_REPLIES
            || self.total_bytes.saturating_add(reply.len()) > MAX_REPLY_BYTES
        {
            return;
        }
        self.total_bytes += reply.len();
        self.items.push(reply);
    }

    pub(super) fn extend(&mut self, replies: impl IntoIterator<Item = Vec<u8>>) {
        for reply in replies {
            self.push(reply);
        }
    }

    pub(super) fn take(&mut self) -> Vec<Vec<u8>> {
        self.total_bytes = 0;
        std::mem::take(&mut self.items)
    }

    #[cfg_attr(not(test), allow(dead_code, reason = "queried by tests"))]
    pub(super) fn len(&self) -> usize {
        self.items.len()
    }

    #[cfg_attr(not(test), allow(dead_code, reason = "queried by tests"))]
    pub(super) fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
}

/// Side-channel event queue capped at [`MAX_SIDE_EVENTS`]; overflow drops the
/// oldest event.
#[derive(Debug)]
pub(super) struct BoundedQueue<T> {
    items: VecDeque<T>,
}

impl<T> Default for BoundedQueue<T> {
    fn default() -> Self {
        Self {
            items: VecDeque::new(),
        }
    }
}

impl<T> BoundedQueue<T> {
    pub(super) fn push(&mut self, item: T) {
        if self.items.len() >= MAX_SIDE_EVENTS {
            self.items.pop_front();
        }
        self.items.push_back(item);
    }

    pub(super) fn take(&mut self) -> Vec<T> {
        std::mem::take(&mut self.items).into()
    }

    #[cfg_attr(not(test), allow(dead_code, reason = "queried by tests"))]
    pub(super) fn len(&self) -> usize {
        self.items.len()
    }

    #[cfg_attr(not(test), allow(dead_code, reason = "queried by tests"))]
    pub(super) fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
}

/// Truncates `s` to at most `max` bytes on a UTF-8 char boundary.
pub(super) fn truncate_utf8(s: &mut String, max: usize) {
    if s.len() <= max {
        return;
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    s.truncate(end);
}

/// Grid and scrollback for one terminal.
pub struct Scrollback {
    cols: u16,
    rows: u16,
    scrollback_limit: usize,
    history: HistoryStore,
    pool: Option<Arc<SharedRowPool>>,
    screen: Vec<Row>,
    /// Retained rows below the active viewport after a resize around an early cursor.
    reflow_tail: VecDeque<Row>,
    alt: Vec<Row>,
    in_alt: bool,
    /// Queried DEC alt-screen mode bits (Ghostty modes.set); independent of `in_alt`.
    mode_alt_47: bool,
    mode_alt_1047: bool,
    mode_alt_1049: bool,
    charset_primary: CharsetState,
    charset_alt: CharsetState,
    cursor: CursorState,
    /// Configured default shape; applied at spawn/reload and restored by 0 q / RIS.
    default_cursor_shape: CursorShape,
    /// Configured default blink. DEC12 toggles are ignored (concrete default).
    default_cursor_blink: bool,
    /// Effective blink (DECSCUSR or default). Terminal-wide, like Ghostty mode 12.
    cursor_blink: bool,
    /// True until DECSCUSR 1–6; CSI 0 q / RIS restore the configured default.
    using_default_cursor: bool,
    saved_primary: SavedCursor,
    saved_alt: SavedCursor,
    main_cursor: CursorState,
    main_wrap_pending: bool,
    /// Inactive screen's live cursor/pen/wrap. Swap on a real switch.
    other_live: LiveScreen,
    pen: Pen,
    origin: bool,
    /// ANSI IRM (CSI 4 h / 4 l). Default off; RIS clears via new_inner.
    insert_mode: bool,
    /// DEC mode 69 (DECLRMM). When set, CSI s is DECSLRM.
    lr_margin: bool,
    wrap: bool,
    wrap_pending: bool,
    /// DEC DECSCA: when set, printed cells get `Attr::PROTECTED`.
    protected_write: bool,
    scroll_top: u16,
    scroll_bottom: u16,
    /// Inclusive left/right margins (Ghostty scrolling_region.left/right).
    scroll_left: u16,
    scroll_right: u16,
    view_offset: u32,
    selection: Option<(GridPosition, GridPosition)>,
    title: String,
    free: Vec<Row>,
    /// Full-width screen buffers handed over when a row moves into history,
    /// with the dirty prefix and the blank that covers the rest at handover.
    full_bufs: Vec<(Vec<Cell>, usize, Option<Cell>)>,
    /// Compact history buffers reclaimed when a pruned row is reused.
    compact_bufs: Vec<Vec<Cell>>,
    /// Legacy "something changed" flag. Set by mutations that do not track a
    /// row (including protocol handlers); a take upgrades it to a full repaint.
    dirty: bool,
    /// Per-row change tracking for the visible grid.
    dirty_tracker: DirtyTracker,
    /// Ring offset for the primary screen. Visible row `r` is `screen[(ring+r)%n]`.
    ring: usize,
    cwd: String,
    replies: BoundedReplies,
    notifications: BoundedQueue<(String, String)>,
    host_events: BoundedQueue<crate::HostEvent>,
    prompt_marks: Vec<PromptMark>,
    graphics: GraphicsStore,
    // The shell and alternate-screen applications own independent mode stacks.
    keyboard: [KeyboardMode; 2],
    input_modes: InputModes,
    base_palette: crate::Palette,
    colors: Option<Arc<crate::ColorOverrides>>,
    clipboard_policy: crate::ClipboardPolicy,
    effects: BoundedQueue<crate::TerminalEffect>,
    /// Latest agent status from OSC 7501. RIS clears it.
    agent_status: Option<crate::AgentStatus>,
    /// Pending OSC 7501 status transitions.
    agent_status_events: BoundedQueue<crate::Osc7501Event>,
    /// Pack cold history chunks automatically as rows are committed.
    auto_pack_cold: bool,
    /// Active OSC 8 link key (see `protocol::encode_link`).
    hyperlink: Option<Arc<str>>,
    /// Application progress from OSC 9;4. `None` is cleared.
    progress: Option<crate::PaneProgress>,
    /// ANSI mode 20 (LNM): LF/VT/FF also perform CR.
    lnm: bool,
    /// DEC mode 5 (DECSCNM): reverse video.
    reverse_video: bool,
    /// DEC modes 45/1045: BS at column 0 wraps onto the previous wrapped row.
    reverse_wraparound: bool,
    /// DEC mode 1007: wheel scroll is sent as cursor keys on the alt screen.
    alternate_scroll: bool,
    /// DEC mode 1016: SGR mouse reports carry pixel coordinates.
    mouse_sgr_pixels: bool,
    /// DEC mode 1048: last set/reset state (set saves, reset restores the cursor).
    mode_1048: bool,
    /// DEC mode 2048: in-band resize notifications.
    in_band_resize: bool,
    /// XTSAVE (`CSI ? Pm s`) snapshots, consumed by XTRESTORE (`CSI ? Pm r`).
    saved_dec_modes: HashMap<i32, bool>,
    /// Horizontal tab stops (HTS / TBC), kept in sync with `cols`.
    tabstops: Tabstops,
    /// DEC mode 2027: combine zero-width/joining scalars into grapheme clusters.
    grapheme_clustering: bool,
    /// DEC mode 2031: report color-scheme changes (`CSI ? 997 ; Ps n`).
    color_scheme_reporting: bool,
    /// Host color scheme reported for mode 2031 / `CSI ? 996 n`.
    color_scheme_dark: bool,
    osc_bel: bool,
    cell_pixels: (u32, u32),
    last_exit: Option<i32>,
    pending_cmd: bool,
    blocks: Vec<CommandBlock>,
    next_block_id: u64,
    open_block: Option<OpenBlock>,
    pub(crate) now_ms: u64,
    /// Terminal.zig `flags.shell_redraws_prompt`; default `.true`.
    shell_redraws_prompt: PromptRedraw,
    semantic_content: SemanticContent,
    /// Absolute row of the current prompt start (OSC 133 A/N/P). Not old marks.
    prompt_redraw_start: Option<u32>,
    sync: SyncPresentation,
}
impl Scrollback {
    /// Sets the cursor shape.
    pub fn shape(&mut self, shape: CursorShape) {
        self.cursor.shape = shape;
    }

    fn device_status(&mut self, params: &[i32], intermediates: &[u8]) {
        // Private DSR 996: color-scheme query (contour/kitty convention).
        if intermediates == b"?" && param(params, 0, 0) == 996 {
            let report = self.color_scheme_report();
            self.replies.push(report);
            return;
        }
        // DECXCPR (`CSI ? 6 n`) echoes the `?` in its reply.
        let private = if intermediates == b"?" { "?" } else { "" };
        match param(params, 0, 0) {
            5 => self.replies.push(b"\x1b[0n".to_vec()),
            6 => {
                let r = if self.origin {
                    self.cursor.row.saturating_sub(self.scroll_top)
                } else {
                    self.cursor.row
                }
                .saturating_add(1);
                let c = if self.origin {
                    self.cursor.col.saturating_sub(self.scroll_left)
                } else {
                    self.cursor.col
                }
                .saturating_add(1);
                self.replies
                    .push(format!("\x1b[{private}{r};{c}R").into_bytes());
            }
            _ => {}
        }
    }

    /// DECRQM (`CSI Ps $ p` / `CSI ? Ps $ p`). Reply `CSI [? ]Ps ; Pm $ y`
    /// with Pm=1 set, 2 reset, 0 unsupported. Only Trex-implemented modes.
    fn request_mode(&mut self, params: &[i32], intermediates: &[u8]) {
        let ansi = match intermediates {
            [b'$'] => true,
            [b'?', b'$'] => false,
            _ => return,
        };
        if params.len() != 1 {
            return;
        }
        let mode = params[0];
        if mode < 0 {
            return;
        }
        let code = self.mode_report_code(mode, ansi);
        if ansi {
            self.replies
                .push(format!("\x1b[{mode};{code}$y").into_bytes());
        } else {
            self.replies
                .push(format!("\x1b[?{mode};{code}$y").into_bytes());
        }
    }

    /// 1 = set, 2 = reset, 0 = not implemented (do not mirror Ghostty's list).
    fn mode_report_code(&self, mode: i32, ansi: bool) -> u8 {
        if ansi {
            return match mode {
                4 => {
                    if self.insert_mode {
                        1
                    } else {
                        2
                    }
                }
                20 => {
                    if self.lnm {
                        1
                    } else {
                        2
                    }
                }
                _ => 0,
            };
        }
        let set = match mode {
            1 => self.input_modes.app_cursor,
            5 => self.reverse_video,
            6 => self.origin,
            7 => self.wrap,
            12 => self.cursor_blink,
            25 => self.cursor.visible,
            47 => self.mode_alt_47,
            1047 => self.mode_alt_1047,
            1049 => self.mode_alt_1049,
            1000 => self.input_modes.mouse_tracking == MouseTracking::PressRelease,
            1002 => self.input_modes.mouse_tracking == MouseTracking::ButtonMotion,
            1003 => self.input_modes.mouse_tracking == MouseTracking::AnyMotion,
            1004 => self.input_modes.focus_reporting,
            1006 => self.input_modes.mouse_sgr,
            1007 => self.alternate_scroll,
            1016 => self.mouse_sgr_pixels,
            45 | 1045 => self.reverse_wraparound,
            1048 => self.mode_1048,
            2048 => self.in_band_resize,
            2004 => self.input_modes.bracketed_paste,
            // VT owns DECSET 2026; presentation hold is the live observable.
            2026 => self.sync.is_held(),
            2027 => self.grapheme_clustering,
            2031 => self.color_scheme_reporting,
            69 => self.lr_margin,
            _ => return 0,
        };
        if set { 1 } else { 2 }
    }

    fn device_attrs(&mut self, intermediates: &[u8]) {
        if intermediates == b"=" {
            // DA3: DCS ! | unit-id ST.
            self.replies.push(b"\x1bP!|00000000\x1b\\".to_vec());
        } else if intermediates.first() == Some(&b'>') {
            self.replies.push(b"\x1b[>0;10;1c".to_vec());
        } else {
            self.replies.push(b"\x1b[?62;1;6;22c".to_vec());
        }
    }

    fn cursor_abs(&self) -> GridPosition {
        let row = if self.in_alt {
            u32::from(self.cursor.row)
        } else {
            self.history.len() as u32 + u32::from(self.cursor.row)
        };
        GridPosition {
            row,
            col: self.cursor.col,
        }
    }

    fn extract_span(&self, start: GridPosition, end: GridPosition) -> String {
        let (start, end) = if (start.row, start.col) <= (end.row, end.col) {
            (start, end)
        } else {
            (end, start)
        };
        let mut out = String::new();
        self.for_each_logical_row_range(start.row, end.row.saturating_add(1), &mut |abs, row| {
            let c0 = if abs == start.row {
                start.col as usize
            } else {
                0
            };
            let c1 = if abs == end.row {
                (end.col as usize).min(row.used)
            } else {
                row.used
            };
            if c0 < c1 {
                row.append_text(&mut out, c0..c1);
            }
            if abs != end.row && !row.wrapped {
                out.push('\n');
            }
        });
        out.trim().to_string()
    }
}

#[cfg(test)]
mod protocol_conformance_tests;
#[cfg(test)]
mod tests;
