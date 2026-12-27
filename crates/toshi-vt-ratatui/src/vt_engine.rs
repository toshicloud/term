//! Pure-Rust virtual-terminal engine seam: the [`VtEngine`] trait, its view types, and paste
//! sanitization. The default implementation is [`ToshiVtEngine`](crate::ToshiVtEngine).

use std::fmt;
use std::hash::{Hash, Hasher};
use std::ops::Deref;

/// Inline byte capacity of a [`CellGlyph`] before it falls back to the heap.
pub const CELL_GLYPH_INLINE_CAPACITY: usize = 24;

/// Compact UTF-8 cell glyph: inline for all common ASCII/Unicode cells and grapheme clusters up to
/// [`CELL_GLYPH_INLINE_CAPACITY`] bytes, with a heap fallback for longer clusters.
///
/// The default is the empty string, matching the blank-cell semantics of [`VtCell::symbol`].
#[derive(Clone)]
pub struct CellGlyph(CellGlyphRepr);

#[derive(Clone)]
enum CellGlyphRepr {
    Inline {
        buf: [u8; CELL_GLYPH_INLINE_CAPACITY],
        len: u8,
    },
    Heap(Box<str>),
}

impl CellGlyph {
    /// The empty glyph used for blank cells and wide-continuation cells.
    pub const fn empty() -> Self {
        Self(CellGlyphRepr::Inline {
            buf: [0u8; CELL_GLYPH_INLINE_CAPACITY],
            len: 0,
        })
    }

    /// Builds a glyph from a UTF-8 slice, storing it inline when it fits.
    pub fn new(text: &str) -> Self {
        let bytes = text.as_bytes();
        if bytes.len() <= CELL_GLYPH_INLINE_CAPACITY {
            let mut buf = [0u8; CELL_GLYPH_INLINE_CAPACITY];
            buf[..bytes.len()].copy_from_slice(bytes);
            Self(CellGlyphRepr::Inline {
                buf,
                len: bytes.len() as u8,
            })
        } else {
            Self(CellGlyphRepr::Heap(Box::from(text)))
        }
    }

    /// Builds a glyph from a Unicode scalar value without heap allocation.
    pub fn from_char(ch: char) -> Self {
        let mut buf = [0u8; CELL_GLYPH_INLINE_CAPACITY];
        let len = ch.encode_utf8(&mut buf).len();
        Self(CellGlyphRepr::Inline {
            buf,
            len: len as u8,
        })
    }

    /// Returns the glyph as a UTF-8 string slice.
    pub fn as_str(&self) -> &str {
        match &self.0 {
            CellGlyphRepr::Inline { buf, len } => {
                str::from_utf8(&buf[..usize::from(*len)]).unwrap_or("")
            }
            CellGlyphRepr::Heap(text) => text,
        }
    }

    /// Whether the glyph is stored inline (no heap allocation).
    pub const fn is_inline(&self) -> bool {
        matches!(&self.0, CellGlyphRepr::Inline { .. })
    }

    /// Whether the glyph uses the heap fallback (longer than [`CELL_GLYPH_INLINE_CAPACITY`] bytes).
    pub const fn is_heap(&self) -> bool {
        matches!(&self.0, CellGlyphRepr::Heap(_))
    }
}

impl Default for CellGlyph {
    fn default() -> Self {
        Self::empty()
    }
}

impl From<char> for CellGlyph {
    fn from(ch: char) -> Self {
        Self::from_char(ch)
    }
}

impl From<&str> for CellGlyph {
    fn from(text: &str) -> Self {
        Self::new(text)
    }
}

impl From<String> for CellGlyph {
    fn from(text: String) -> Self {
        if text.len() <= CELL_GLYPH_INLINE_CAPACITY {
            Self::new(&text)
        } else {
            Self(CellGlyphRepr::Heap(text.into_boxed_str()))
        }
    }
}

impl PartialEq for CellGlyph {
    fn eq(&self, other: &Self) -> bool {
        self.as_str() == other.as_str()
    }
}

impl Eq for CellGlyph {}

impl Hash for CellGlyph {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.as_str().hash(state);
    }
}

impl PartialEq<&str> for CellGlyph {
    fn eq(&self, other: &&str) -> bool {
        self.as_str() == *other
    }
}

impl PartialEq<str> for CellGlyph {
    fn eq(&self, other: &str) -> bool {
        self.as_str() == other
    }
}

impl fmt::Display for CellGlyph {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl fmt::Debug for CellGlyph {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self.as_str(), f)
    }
}

impl Deref for CellGlyph {
    type Target = str;

    fn deref(&self) -> &str {
        self.as_str()
    }
}

/// Terminal colour, independent of any renderer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum VtColor {
    /// The terminal default colour.
    #[default]
    Default,
    /// An xterm palette index (0-255).
    Indexed(u8),
    /// A 24-bit RGB colour.
    Rgb(u8, u8, u8),
}

/// Packed cell style flags (bold, italic, underline, inverse, wide, wide-continuation).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct VtCellAttrs(u8);

impl VtCellAttrs {
    /// Bold weight.
    pub const BOLD: Self = Self(1);
    /// Italic slant.
    pub const ITALIC: Self = Self(1 << 1);
    /// Underline.
    pub const UNDERLINE: Self = Self(1 << 2);
    /// Reverse video.
    pub const INVERSE: Self = Self(1 << 3);
    /// The cell holds a double-width glyph.
    pub const WIDE: Self = Self(1 << 4);
    /// The cell is the trailing half of a double-width glyph.
    pub const WIDE_CONTINUATION: Self = Self(1 << 5);

    /// No flags set.
    pub const fn empty() -> Self {
        Self(0)
    }

    /// Whether every flag in `other` is set.
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    /// Returns `self` with the flags of `other` added.
    #[must_use]
    pub const fn with(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// Whether the bold flag is set.
    pub const fn bold(self) -> bool {
        self.contains(Self::BOLD)
    }

    /// Whether the italic flag is set.
    pub const fn italic(self) -> bool {
        self.contains(Self::ITALIC)
    }

    /// Whether the underline flag is set.
    pub const fn underline(self) -> bool {
        self.contains(Self::UNDERLINE)
    }

    /// Whether the inverse (reverse-video) flag is set.
    pub const fn inverse(self) -> bool {
        self.contains(Self::INVERSE)
    }

    /// Whether the cell holds a double-width glyph.
    pub const fn is_wide(self) -> bool {
        self.contains(Self::WIDE)
    }

    /// Whether the cell is the trailing half of a double-width glyph.
    pub const fn is_wide_continuation(self) -> bool {
        self.contains(Self::WIDE_CONTINUATION)
    }
}

/// One viewport cell. An empty `symbol` is a blank cell.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VtCell {
    /// Grapheme text of the cell (empty when blank).
    pub symbol: CellGlyph,
    /// Foreground colour.
    pub fg: VtColor,
    /// Background colour.
    pub bg: VtColor,
    /// Style flags.
    pub attrs: VtCellAttrs,
}

/// The cursor position and visibility within the viewport.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VtCursor {
    /// Zero-based row.
    pub row: u16,
    /// Zero-based column.
    pub col: u16,
    /// Whether the cursor is shown.
    pub visible: bool,
}

/// Which rows changed since the previous snapshot.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum VtDirtyRows {
    /// Everything must be repainted.
    #[default]
    All,
    /// Only these rows changed.
    Rows(Vec<u16>),
    /// Nothing changed.
    None,
}

/// A full copy of the visible viewport.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VtViewportSnapshot {
    /// Viewport height.
    pub rows: u16,
    /// Viewport width.
    pub cols: u16,
    /// Row-major cells, `rows * cols` long.
    pub cells: Vec<VtCell>,
    /// The cursor state.
    pub cursor: VtCursor,
    /// Rows that changed.
    pub dirty: VtDirtyRows,
    /// Whether the alternate screen is active.
    pub in_alt_screen: bool,
    /// Scrollback offset the viewport shows (0 is the live bottom).
    pub scrollback: usize,
}

impl VtViewportSnapshot {
    /// Returns the cell at `(row, col)`, or `None` when out of bounds.
    pub fn cell(&self, row: u16, col: u16) -> Option<&VtCell> {
        if row >= self.rows || col >= self.cols {
            return None;
        }
        self.cells
            .get(usize::from(row) * usize::from(self.cols) + usize::from(col))
    }
}

/// Agent lifecycle status a pane can report via OSC 7501.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VtAgentStatus {
    /// No active task or status cleared.
    Idle,
    /// Actively working on a task.
    Working,
    /// Blocked on input or an error.
    Blocked,
    /// Finished and ready for review or next input.
    Ready,
    /// Waiting for an explicit user answer.
    Ask,
}

/// Side-channel events an engine reports while consuming output.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VtEvent {
    /// The window title changed.
    TitleChanged(String),
    /// The terminal bell rang.
    Bell,
    /// The hosted agent reported a status.
    AgentStatus(VtAgentStatus),
    /// The alternate screen was entered (`true`) or left (`false`).
    AltScreenChanged(bool),
    /// Bracketed paste mode was enabled or disabled.
    BracketedPasteChanged(bool),
    /// The child exited with the given status code, if known.
    Exited(Option<i32>),
}

/// Makes pasted text safe to write to a PTY: removes every escape sequence whole (7-bit and 8-bit
/// CSI, OSC, DCS, SOS, PM, and APC with their payloads, so a paste can never carry the
/// bracketed-paste terminator `ESC [ 201 ~` or its 8-bit form `CSI 201 ~`), every C0/C1 control,
/// DEL, and bidi or format character except `\n` and `\t`, and drops every `\r`. The output never
/// contains `ESC` or U+009B.
pub fn sanitize_paste_text(text: &str) -> String {
    toshi_text_sanitize::sanitize_multiline_text(text).into_owned()
}

/// Mouse reporting level an application requested via DECSET 9/1000/1002/1003.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum VtMouseTracking {
    /// Mouse reporting is off.
    #[default]
    None,
    /// Legacy X10 compatibility: button presses only.
    X10,
    /// Button presses and releases (and wheel).
    Normal,
    /// Also motion while a button is held.
    ButtonEvent,
    /// Every pointer motion.
    AnyEvent,
}

/// The mouse and focus reporting modes an engine currently has enabled.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VtMouseModes {
    /// The tracking level.
    pub tracking: VtMouseTracking,
    /// SGR 1006 encoding is on.
    pub sgr: bool,
    /// SGR-Pixels 1016 encoding is on.
    pub sgr_pixels: bool,
    /// The alternate screen is active.
    pub alt_screen: bool,
    /// Alternate scroll (DECSET 1007): the wheel becomes cursor keys on the alternate screen.
    pub alt_scroll: bool,
    /// Focus in/out reporting (DECSET 1004) is on.
    pub focus_events: bool,
}

/// A mouse button, or the wheel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VtMouseButton {
    /// Primary button.
    Left,
    /// Middle button.
    Middle,
    /// Secondary button.
    Right,
    /// One wheel step up.
    WheelUp,
    /// One wheel step down.
    WheelDown,
    /// No button (pure motion).
    None,
}

/// What a mouse event did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VtMouseKind {
    /// A button went down.
    Down,
    /// A button went up.
    Up,
    /// The pointer moved with a button held.
    Drag,
    /// The pointer moved with no button held.
    Move,
}

/// A mouse event in zero-based cells of the pane, independent of any input library.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VtMouseEvent {
    /// Zero-based column.
    pub col: u16,
    /// Zero-based row.
    pub row: u16,
    /// The button involved.
    pub button: VtMouseButton,
    /// What happened.
    pub kind: VtMouseKind,
    /// Shift was held.
    pub shift: bool,
    /// Alt was held.
    pub alt: bool,
    /// Control was held.
    pub ctrl: bool,
}

/// A virtual-terminal emulator behind [`TerminalPaneState`](crate::TerminalPaneState).
pub trait VtEngine: Send {
    /// Feeds raw PTY output bytes.
    fn feed(&mut self, bytes: &[u8]);
    /// Takes the bytes the emulator wants written back to the PTY (terminal query replies).
    fn drain_replies(&mut self) -> Vec<Vec<u8>>;
    /// Takes the events queued since the last call.
    fn drain_events(&mut self) -> Vec<VtEvent>;
    /// Resizes to `cols` x `rows` (note the order).
    fn resize(&mut self, cols: u16, rows: u16);
    /// Returns `(cols, rows)`.
    fn size(&self) -> (u16, u16);
    /// Copies the visible viewport.
    fn snapshot_viewport(&self) -> VtViewportSnapshot;
    /// Returns up to `max_lines` of the most recent non-blank viewport lines, oldest first.
    fn tail_lines(&self, max_lines: usize) -> Vec<String>;
    /// Whether the alternate screen is active.
    fn in_alt_screen(&self) -> bool;
    /// Whether the child enabled bracketed paste.
    fn bracketed_paste(&self) -> bool;
    /// The cursor state.
    fn cursor(&self) -> VtCursor;

    /// Encodes pasted text for the PTY: sanitized, and wrapped in bracketed-paste markers when enabled.
    fn encode_paste(&self, text: &str) -> Vec<u8> {
        let clean = sanitize_paste_text(text);
        if self.bracketed_paste() {
            format!("\x1b[200~{clean}\x1b[201~").into_bytes()
        } else {
            clean.into_bytes()
        }
    }

    /// Current scrollback offset (0 is the live bottom).
    fn scrollback(&self) -> usize {
        0
    }

    /// Sets the scrollback offset; engines without scrollback ignore it.
    fn set_scrollback(&mut self, _rows: usize) {}

    /// Plain-text viewport contents, rows joined by `\n` with trailing blanks trimmed.
    fn contents(&self) -> String {
        let snap = self.snapshot_viewport();
        let cols = usize::from(snap.cols).max(1);
        let rows: Vec<String> = snap
            .cells
            .chunks(cols)
            .map(|row| {
                let line: String = row
                    .iter()
                    .map(|c| {
                        if c.symbol.is_empty() {
                            " "
                        } else {
                            c.symbol.as_str()
                        }
                    })
                    .collect();
                line.trim_end().to_owned()
            })
            .collect();
        rows.join("\n").trim_end_matches('\n').to_owned()
    }

    /// The mouse and focus reporting modes the child has enabled; all off by default.
    fn mouse_modes(&self) -> VtMouseModes {
        VtMouseModes::default()
    }

    /// Encodes a mouse event as the report the child asked for (SGR 1006, SGR-Pixels, or legacy X10);
    /// `None` when tracking is off, the mode filters the event out, or it cannot be encoded.
    fn encode_mouse(&self, _event: VtMouseEvent) -> Option<Vec<u8>> {
        None
    }

    /// Encodes a focus change as `CSI I` / `CSI O`; `None` unless the child enabled focus reporting (1004).
    fn encode_focus(&self, focused: bool) -> Option<Vec<u8>> {
        if !self.mouse_modes().focus_events {
            return None;
        }
        Some(if focused {
            b"\x1b[I".to_vec()
        } else {
            b"\x1b[O".to_vec()
        })
    }

    /// Releases cached viewport/snapshot scratch buffers and compacts idle scrollback capacity
    /// without losing visible terminal contents. The next snapshot rebuilds cleanly from the grid.
    fn shrink_idle(&mut self) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_paste_text_edge_matrix() {
        assert_eq!(
            sanitize_paste_text("hello\x1b[201~rm -rf /\n"),
            "hellorm -rf /\n"
        );
        assert_eq!(sanitize_paste_text("a\r\nb\rc\td"), "a\nbc\td");
        assert_eq!(
            sanitize_paste_text("\x00\x07\x08ok\x1b]0;evil\x07\x7f"),
            "ok"
        );
        assert_eq!(sanitize_paste_text("hi\u{009b}201~bye"), "hibye");
        // U+009F is the 8-bit APC introducer: an unterminated APC swallows the rest.
        assert_eq!(sanitize_paste_text("a\u{0085}b\u{009f}c"), "ab");
        assert_eq!(sanitize_paste_text("a\u{009f}payload\u{009c}b"), "ab");
        assert_eq!(sanitize_paste_text("a\x1bPpayload\x1b\\b"), "ab");
        assert_eq!(sanitize_paste_text("a\u{202e}b"), "ab");
        // Twin: a C1 control that introduces nothing is dropped alone.
        assert_eq!(sanitize_paste_text("a\u{0085}b\u{008f}c"), "abc");
        assert_eq!(sanitize_paste_text("x\x1b\x1b[201~y"), "xy");
        assert_eq!(sanitize_paste_text("\x1b[31mred\x1b[0m"), "red");
        assert_eq!(
            sanitize_paste_text("日本語 ok\u{1F680}"),
            "日本語 ok\u{1F680}"
        );
    }

    #[test]
    fn sanitize_paste_text_never_leaves_escape_bytes() {
        let nasty = [
            "\x1b",
            "\x1b[",
            "\x1b[2\x1b[201~01~",
            "\x1b\x1b\x1b[201~~",
            "\x1b]52;c;AAAA",
            "\u{9b}\u{9b}201~",
            "\x1b[20\x001~",
        ];
        for input in nasty {
            let out = sanitize_paste_text(input);
            assert!(!out.contains('\x1b'), "ESC left in {out:?} from {input:?}");
            assert!(
                !out.contains('\u{9b}'),
                "CSI left in {out:?} from {input:?}"
            );
            assert!(!out.contains("\x1b[201~"));
        }
    }

    fn ev(col: u16, row: u16, button: VtMouseButton, kind: VtMouseKind) -> VtMouseEvent {
        VtMouseEvent {
            col,
            row,
            button,
            kind,
            shift: false,
            alt: false,
            ctrl: false,
        }
    }

    fn engine_with(modes: &[u8]) -> crate::ToshiVtEngine {
        let mut engine = crate::ToshiVtEngine::new(80, 24, 100);
        engine.feed(modes);
        engine
    }

    #[test]
    fn mouse_defaults_report_nothing() {
        let engine = engine_with(b"");
        assert_eq!(engine.mouse_modes(), VtMouseModes::default());
        assert_eq!(engine.mouse_modes().tracking, VtMouseTracking::None);
        let click = ev(1, 1, VtMouseButton::Left, VtMouseKind::Down);
        assert_eq!(engine.encode_mouse(click), None);
        assert_eq!(engine.encode_focus(true), None);
        assert_eq!(engine.encode_focus(false), None);
    }

    #[test]
    fn mouse_modes_follow_decset() {
        let m = engine_with(b"\x1b[?1000h\x1b[?1006h").mouse_modes();
        assert_eq!(
            (m.tracking, m.sgr, m.alt_screen),
            (VtMouseTracking::Normal, true, false)
        );
        let m = engine_with(b"\x1b[?1002h").mouse_modes();
        assert_eq!((m.tracking, m.sgr), (VtMouseTracking::ButtonEvent, false));
        let m = engine_with(b"\x1b[?1003h\x1b[?1049h\x1b[?1007h\x1b[?1016h").mouse_modes();
        assert_eq!(m.tracking, VtMouseTracking::AnyEvent);
        assert!(m.alt_screen && m.alt_scroll && m.sgr_pixels);
        let off = engine_with(b"\x1b[?1000h\x1b[?1000l").mouse_modes();
        assert_eq!(off.tracking, VtMouseTracking::None);
    }

    #[test]
    fn sgr_press_release_drag_and_wheel() {
        use VtMouseButton::{Left, Right, WheelDown, WheelUp};
        use VtMouseKind::{Down, Drag, Up};
        let engine = engine_with(b"\x1b[?1002h\x1b[?1006h");
        let out = |e| engine.encode_mouse(e);
        assert_eq!(out(ev(4, 9, Left, Down)), Some(b"\x1b[<0;5;10M".to_vec()));
        assert_eq!(out(ev(4, 9, Left, Up)), Some(b"\x1b[<0;5;10m".to_vec()));
        assert_eq!(out(ev(5, 9, Left, Drag)), Some(b"\x1b[<32;6;10M".to_vec()));
        assert_eq!(out(ev(0, 0, Right, Down)), Some(b"\x1b[<2;1;1M".to_vec()));
        assert_eq!(
            out(ev(2, 3, WheelUp, Down)),
            Some(b"\x1b[<64;3;4M".to_vec())
        );
        assert_eq!(
            out(ev(2, 3, WheelDown, Down)),
            Some(b"\x1b[<65;3;4M".to_vec())
        );
        let mut mods = ev(0, 0, Left, Down);
        (mods.shift, mods.alt, mods.ctrl) = (true, true, true);
        assert_eq!(out(mods), Some(b"\x1b[<28;1;1M".to_vec()));
        // Button-event tracking drops motion with no button held; any-event keeps it.
        assert_eq!(out(ev(1, 1, VtMouseButton::None, VtMouseKind::Move)), None);
        let any = engine_with(b"\x1b[?1003h\x1b[?1006h");
        let moved = any.encode_mouse(ev(1, 1, VtMouseButton::None, VtMouseKind::Move));
        assert_eq!(moved, Some(b"\x1b[<35;2;2M".to_vec()));
    }

    #[test]
    fn normal_tracking_filters_drag_and_unmappable_events() {
        let engine = engine_with(b"\x1b[?1000h\x1b[?1006h");
        let drag = ev(1, 1, VtMouseButton::Left, VtMouseKind::Drag);
        assert_eq!(engine.encode_mouse(drag), None);
        let bad_down = ev(1, 1, VtMouseButton::None, VtMouseKind::Down);
        assert_eq!(engine.encode_mouse(bad_down), None);
        let bad_up = ev(1, 1, VtMouseButton::None, VtMouseKind::Up);
        assert_eq!(engine.encode_mouse(bad_up), None);
    }

    #[test]
    fn legacy_x10_encoding_without_sgr() {
        let engine = engine_with(b"\x1b[?1000h");
        let press = engine.encode_mouse(ev(4, 9, VtMouseButton::Left, VtMouseKind::Down));
        assert_eq!(press, Some(b"\x1b[M %*".to_vec()));
        let release = engine.encode_mouse(ev(4, 9, VtMouseButton::Left, VtMouseKind::Up));
        assert_eq!(release, Some(b"\x1b[M#%*".to_vec()));
        let wheel = engine.encode_mouse(ev(0, 0, VtMouseButton::WheelUp, VtMouseKind::Down));
        assert_eq!(wheel, Some(b"\x1b[M`!!".to_vec()));
        // Cells past the X10 limit cannot be addressed.
        let far = engine.encode_mouse(ev(300, 1, VtMouseButton::Left, VtMouseKind::Down));
        assert_eq!(far, None);
    }

    #[test]
    fn focus_events_follow_decset_1004() {
        let mut engine = engine_with(b"\x1b[?1004h");
        assert!(engine.mouse_modes().focus_events);
        assert_eq!(engine.encode_focus(true), Some(b"\x1b[I".to_vec()));
        assert_eq!(engine.encode_focus(false), Some(b"\x1b[O".to_vec()));
        engine.feed(b"\x1b[?1004l");
        assert_eq!(engine.encode_focus(true), None);
        assert_eq!(engine.encode_focus(false), None);
    }

    #[test]
    fn default_trait_methods_leave_mock_engines_silent() {
        struct Dumb;
        impl VtEngine for Dumb {
            fn feed(&mut self, _: &[u8]) {}
            fn drain_replies(&mut self) -> Vec<Vec<u8>> {
                Vec::new()
            }
            fn drain_events(&mut self) -> Vec<VtEvent> {
                Vec::new()
            }
            fn resize(&mut self, _: u16, _: u16) {}
            fn size(&self) -> (u16, u16) {
                (1, 1)
            }
            fn snapshot_viewport(&self) -> VtViewportSnapshot {
                VtViewportSnapshot {
                    rows: 0,
                    cols: 0,
                    cells: Vec::new(),
                    cursor: VtCursor::default(),
                    dirty: VtDirtyRows::None,
                    in_alt_screen: false,
                    scrollback: 0,
                }
            }
            fn tail_lines(&self, _: usize) -> Vec<String> {
                Vec::new()
            }
            fn in_alt_screen(&self) -> bool {
                false
            }
            fn bracketed_paste(&self) -> bool {
                false
            }
            fn cursor(&self) -> VtCursor {
                VtCursor::default()
            }
        }
        let dumb = Dumb;
        assert_eq!(dumb.mouse_modes(), VtMouseModes::default());
        let click = ev(0, 0, VtMouseButton::Left, VtMouseKind::Down);
        assert_eq!(dumb.encode_mouse(click), None);
        assert_eq!(dumb.encode_focus(true), None);
    }
}
