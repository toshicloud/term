//! `ratatui-core` widget rendering, palette customization, cursor placement, and `crossterm` key
//! encoding over a [`VtEngine`].

use std::borrow::Cow;
use std::fmt;

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui_core::buffer::{Buffer, Cell, CellDiffOption};
use ratatui_core::layout::Rect;
use ratatui_core::style::{Color, Modifier, Style};
use ratatui_core::widgets::Widget;
use toshi_text_sanitize::sanitize_terminal_text;

use crate::toshi_vt_engine::DefaultVtEngine;
use crate::vt_engine::{VtCell, VtColor, VtEngine, VtViewportSnapshot};

/// Default foreground and background colors and optional cursor styling for [`SnapshotWidget`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TerminalPalette {
    /// Color substituted for [`VtColor::Default`] foreground cells.
    pub default_fg: Color,
    /// Color substituted for [`VtColor::Default`] background cells.
    pub default_bg: Color,
    /// Optional style patched onto the visible live cursor cell inside the rendered area.
    pub cursor_style: Option<Style>,
}

impl Default for TerminalPalette {
    fn default() -> Self {
        Self {
            default_fg: Color::Reset,
            default_bg: Color::Reset,
            cursor_style: None,
        }
    }
}

impl TerminalPalette {
    /// High-contrast dark terminal canvas suitable for embedding inside light host themes.
    pub const fn dark() -> Self {
        Self {
            default_fg: Color::Rgb(205, 214, 244),
            default_bg: Color::Rgb(24, 24, 37),
            cursor_style: None,
        }
    }

    /// Sets the style patched onto the visible live cursor cell.
    #[must_use]
    pub const fn with_cursor_style(mut self, style: Style) -> Self {
        self.cursor_style = Some(style);
        self
    }
}

/// State for an embedded terminal pane backed by a [`VtEngine`].
pub struct TerminalPaneState {
    engine: Box<dyn VtEngine>,
}

impl fmt::Debug for TerminalPaneState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TerminalPaneState")
            .field("rows", &self.size().0)
            .field("cols", &self.size().1)
            .field("cursor", &self.cursor_position())
            .field("alternate_screen", &self.alternate_screen())
            .finish()
    }
}

impl TerminalPaneState {
    /// Creates a new terminal pane with `rows` x `cols` and `scrollback_len` history rows.
    pub fn new(rows: u16, cols: u16, scrollback_len: usize) -> Self {
        Self::with_engine(Box::new(DefaultVtEngine::new(cols, rows, scrollback_len)))
    }

    /// Creates a terminal pane over a caller-supplied engine.
    pub fn with_engine(engine: Box<dyn VtEngine>) -> Self {
        Self { engine }
    }

    /// Returns the backing engine.
    pub fn engine(&self) -> &dyn VtEngine {
        self.engine.as_ref()
    }

    /// Returns the backing engine mutably (events, replies, paste encoding).
    pub fn engine_mut(&mut self) -> &mut dyn VtEngine {
        self.engine.as_mut()
    }

    /// Feeds raw PTY output bytes into the terminal emulator.
    pub fn process(&mut self, bytes: &[u8]) {
        self.engine.feed(bytes);
    }

    /// Resizes the terminal screen to `rows` x `cols`.
    pub fn resize(&mut self, rows: u16, cols: u16) {
        self.engine.resize(cols, rows);
    }

    /// Sets the scrollback offset (0 is the live bottom).
    pub fn set_scrollback(&mut self, rows: usize) {
        self.engine.set_scrollback(rows);
    }

    /// Returns the current scrollback offset.
    pub fn scrollback(&self) -> usize {
        self.engine.scrollback()
    }

    /// Returns `(rows, cols)`.
    pub fn size(&self) -> (u16, u16) {
        let (cols, rows) = self.engine.size();
        (rows, cols)
    }

    /// Returns the current cursor `(row, col)`.
    pub fn cursor_position(&self) -> (u16, u16) {
        let cursor = self.engine.cursor();
        (cursor.row, cursor.col)
    }

    /// Returns whether the cursor is currently visible.
    pub fn cursor_visible(&self) -> bool {
        self.engine.cursor().visible
    }

    /// Returns whether the terminal is currently on the alternate screen buffer.
    pub fn alternate_screen(&self) -> bool {
        self.engine.in_alt_screen()
    }

    /// Returns the plain-text screen contents.
    pub fn contents(&self) -> String {
        self.engine.contents()
    }

    /// Renders the terminal screen into `buf` at `area` using [`TerminalPalette::default()`],
    /// returning the buffer cursor position `(x, y)` when the cursor is visible on the live screen
    /// inside the clipped area.
    pub fn render_into(&self, buf: &mut Buffer, area: Rect) -> Option<(u16, u16)> {
        self.render_with_palette(buf, area, TerminalPalette::default())
    }

    /// Renders the terminal screen into `buf` at `area` using `palette`, returning the buffer
    /// cursor position `(x, y)` when the cursor is visible on the live screen inside the clipped
    /// area.
    pub fn render_with_palette(
        &self,
        buf: &mut Buffer,
        area: Rect,
        palette: TerminalPalette,
    ) -> Option<(u16, u16)> {
        let snapshot = self.engine.snapshot_viewport();
        render_snapshot_into(buf, area, &snapshot, palette)
    }
}

impl Widget for &TerminalPaneState {
    fn render(self, area: Rect, buf: &mut Buffer) {
        let snapshot = self.engine.snapshot_viewport();
        SnapshotWidget::new(&snapshot).render(area, buf);
    }
}

/// Renders a VT viewport `snapshot` into `buf` clipped to `area` with `palette`, returning the
/// buffer cursor coordinate `(x, y)` when visible on the live screen inside the clipped area.
pub fn render_snapshot_into(
    buf: &mut Buffer,
    area: Rect,
    snapshot: &VtViewportSnapshot,
    palette: TerminalPalette,
) -> Option<(u16, u16)> {
    let clipped = area.intersection(buf.area);
    SnapshotWidget::new(snapshot)
        .palette(palette)
        .render(area, buf);
    clipped_cursor_position(area, clipped, snapshot)
}

/// Computes the buffer cursor coordinate `(x, y)` for `snapshot` inside `area`, returning `None`
/// when the cursor is hidden, scrolled back, or outside `area` / the snapshot bounds.
pub fn cursor_position_in_area(area: Rect, snapshot: &VtViewportSnapshot) -> Option<(u16, u16)> {
    let cursor = snapshot.cursor;
    if !cursor.visible || snapshot.scrollback != 0 {
        return None;
    }
    let draw_rows = area.height.min(snapshot.rows);
    let draw_cols = area.width.min(snapshot.cols);
    if cursor.row < draw_rows && cursor.col < draw_cols {
        Some((
            area.x.checked_add(cursor.col)?,
            area.y.checked_add(cursor.row)?,
        ))
    } else {
        None
    }
}

fn clipped_cursor_position(
    area: Rect,
    clipped: Rect,
    snapshot: &VtViewportSnapshot,
) -> Option<(u16, u16)> {
    cursor_position_in_area(area, snapshot).filter(|&(cx, cy)| {
        cx >= clipped.x && cx < clipped.right() && cy >= clipped.y && cy < clipped.bottom()
    })
}

/// A viewport snapshot drawn as a `ratatui_core::widgets::Widget`: sanitized cells, full-RGB
/// styles, wide-glyph continuation skipping, and configurable [`TerminalPalette`].
#[derive(Clone, Copy, Debug)]
pub struct SnapshotWidget<'a> {
    snapshot: &'a VtViewportSnapshot,
    palette: TerminalPalette,
}

impl<'a> SnapshotWidget<'a> {
    /// Creates a widget drawing `snapshot` with [`TerminalPalette::default()`].
    pub const fn new(snapshot: &'a VtViewportSnapshot) -> Self {
        Self {
            snapshot,
            palette: TerminalPalette {
                default_fg: Color::Reset,
                default_bg: Color::Reset,
                cursor_style: None,
            },
        }
    }

    /// Applies `palette` for default cell colors and optional cursor styling.
    #[must_use]
    pub const fn palette(mut self, palette: TerminalPalette) -> Self {
        self.palette = palette;
        self
    }

    /// Returns the underlying viewport snapshot.
    pub const fn snapshot(&self) -> &'a VtViewportSnapshot {
        self.snapshot
    }
}

impl Widget for SnapshotWidget<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        let clipped = area.intersection(buf.area);
        if clipped.is_empty() {
            return;
        }
        let snap = self.snapshot;
        let row_off = clipped.y.saturating_sub(area.y);
        let col_off = clipped.x.saturating_sub(area.x);
        let draw_rows = clipped.height.min(snap.rows.saturating_sub(row_off));
        let draw_cols = clipped.width.min(snap.cols.saturating_sub(col_off));

        for row in 0..draw_rows {
            let y = clipped.y + row;
            let snap_row = row + row_off;
            let mut col = 0u16;
            while col < draw_cols {
                let x = clipped.x + col;
                let snap_col = col + col_off;
                let Some(vt_cell) = snap.cell(snap_row, snap_col) else {
                    buf[(x, y)].reset();
                    col += 1;
                    continue;
                };
                if vt_cell.attrs.is_wide_continuation() {
                    if col == 0 {
                        buf[(x, y)].reset();
                    }
                    col += 1;
                    continue;
                }
                let style = vt_cell_style(vt_cell, self.palette);
                let is_wide = vt_cell.attrs.is_wide();
                if is_wide && col + 1 >= draw_cols {
                    buf[(x, y)].reset();
                    break;
                }
                let raw = if vt_cell.symbol.is_empty() {
                    " "
                } else {
                    vt_cell.symbol.as_str()
                };
                let clean = sanitize_cell_symbol(raw);
                let sym = if clean.is_empty() {
                    " "
                } else {
                    clean.as_ref()
                };

                let dest = &mut buf[(x, y)];
                dest.set_symbol(sym);
                dest.set_style(style);
                set_cell_skip(dest, false);

                if is_wide {
                    let cont = &mut buf[(x + 1, y)];
                    cont.set_symbol("");
                    cont.set_style(style);
                    set_cell_skip(cont, true);
                    col += 2;
                } else {
                    col += 1;
                }
            }
        }

        if let Some(cursor_style) = self.palette.cursor_style
            && let Some((cx, cy)) = clipped_cursor_position(area, clipped, snap)
        {
            let cell = &mut buf[(cx, cy)];
            cell.set_style(cell.style().patch(cursor_style));
        }
    }
}

/// Sanitizes a single cell symbol while keeping ZWJ (`U+200D`) and presentation variation
/// selectors (`U+FE0E`, `U+FE0F`) when preceded by already-kept visible text, so multi-codepoint
/// emoji sequences keep their terminal cell width and alignment.
///
/// Falls back directly to [`sanitize_terminal_text`] whenever `raw` contains `ESC` or any C1
/// control (`U+0080..=U+009F`) so escape sequences can never be split across a joiner.
fn sanitize_cell_symbol(raw: &str) -> Cow<'_, str> {
    if raw
        .chars()
        .any(|c| c == '\x1b' || ('\u{0080}'..='\u{009F}').contains(&c))
        || !raw.contains(['\u{200D}', '\u{FE0E}', '\u{FE0F}'])
    {
        return sanitize_terminal_text(raw);
    }

    let mut out = String::with_capacity(raw.len());
    let mut start = 0usize;
    for (idx, ch) in raw.char_indices() {
        if matches!(ch, '\u{200D}' | '\u{FE0E}' | '\u{FE0F}') {
            if idx > start {
                let seg = sanitize_terminal_text(&raw[start..idx]);
                out.push_str(seg.as_ref());
            }
            if !out.is_empty() {
                out.push(ch);
            }
            start = idx + ch.len_utf8();
        }
    }
    if start < raw.len() {
        let seg = sanitize_terminal_text(&raw[start..]);
        out.push_str(seg.as_ref());
    }
    Cow::Owned(out)
}

#[inline]
fn set_cell_skip(cell: &mut Cell, skip: bool) {
    cell.set_diff_option(if skip {
        CellDiffOption::Skip
    } else {
        CellDiffOption::None
    });
}

/// Converts a [`VtCell`]'s colors and attributes into a `ratatui_core::style::Style`, applying
/// `palette` to [`VtColor::Default`].
pub fn vt_cell_style(cell: &VtCell, palette: TerminalPalette) -> Style {
    let mut modifier = Modifier::empty();
    if cell.attrs.bold() {
        modifier |= Modifier::BOLD;
    }
    if cell.attrs.italic() {
        modifier |= Modifier::ITALIC;
    }
    if cell.attrs.underline() {
        modifier |= Modifier::UNDERLINED;
    }
    if cell.attrs.inverse() {
        modifier |= Modifier::REVERSED;
    }
    let fg = match cell.fg {
        VtColor::Default => palette.default_fg,
        other => map_vt_color(other),
    };
    let bg = match cell.bg {
        VtColor::Default => palette.default_bg,
        other => map_vt_color(other),
    };
    Style::new().fg(fg).bg(bg).add_modifier(modifier)
}

/// Maps a [`VtColor`] to its corresponding `ratatui_core::style::Color`.
pub fn map_vt_color(color: VtColor) -> Color {
    match color {
        VtColor::Default => Color::Reset,
        VtColor::Indexed(idx) => match idx {
            0 => Color::Black,
            1 => Color::Red,
            2 => Color::Green,
            3 => Color::Yellow,
            4 => Color::Blue,
            5 => Color::Magenta,
            6 => Color::Cyan,
            7 => Color::Gray,
            8 => Color::DarkGray,
            9 => Color::LightRed,
            10 => Color::LightGreen,
            11 => Color::LightYellow,
            12 => Color::LightBlue,
            13 => Color::LightMagenta,
            14 => Color::LightCyan,
            15 => Color::White,
            n => Color::Indexed(n),
        },
        VtColor::Rgb(r, g, b) => Color::Rgb(r, g, b),
    }
}

/// Encodes a `crossterm::event::KeyEvent` into raw VT100/xterm bytes suitable for writing to a PTY.
/// Returns `None` for key-release events, non-transmittable modifier-only keys, or unknown keys.
pub fn encode_key_event(event: KeyEvent) -> Option<Vec<u8>> {
    if event.kind == KeyEventKind::Release {
        return None;
    }
    let ctrl = event.modifiers.contains(KeyModifiers::CONTROL);
    let alt = event.modifiers.contains(KeyModifiers::ALT);
    match event.code {
        KeyCode::Char(c) if ctrl => {
            let lower = c.to_ascii_lowercase();
            let byte = match lower {
                'a'..='z' => (lower as u8) - b'a' + 1,
                '@' | ' ' => 0,
                '[' => 0x1b,
                '\\' => 0x1c,
                ']' => 0x1d,
                '^' => 0x1e,
                '_' => 0x1f,
                _ => return None,
            };
            Some(if alt { vec![0x1b, byte] } else { vec![byte] })
        }
        KeyCode::Char(c) => {
            let mut out = Vec::with_capacity(5);
            if alt {
                out.push(0x1b);
            }
            let mut buf = [0u8; 4];
            out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
            Some(out)
        }
        KeyCode::Enter => Some(vec![b'\r']),
        KeyCode::Backspace => Some(vec![0x7f]),
        KeyCode::Tab => Some(vec![b'\t']),
        KeyCode::BackTab => Some(b"\x1b[Z".to_vec()),
        KeyCode::Esc => Some(vec![0x1b]),
        KeyCode::Up => Some(b"\x1b[A".to_vec()),
        KeyCode::Down => Some(b"\x1b[B".to_vec()),
        KeyCode::Right => Some(b"\x1b[C".to_vec()),
        KeyCode::Left => Some(b"\x1b[D".to_vec()),
        KeyCode::Home => Some(b"\x1b[H".to_vec()),
        KeyCode::End => Some(b"\x1b[F".to_vec()),
        KeyCode::PageUp => Some(b"\x1b[5~".to_vec()),
        KeyCode::PageDown => Some(b"\x1b[6~".to_vec()),
        KeyCode::Delete => Some(b"\x1b[3~".to_vec()),
        KeyCode::Insert => Some(b"\x1b[2~".to_vec()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::vt_engine::{CellGlyph, VtCursor, VtDirtyRows, VtEvent};

    fn row_text(buf: &Buffer, row: u16) -> String {
        let mut s = String::new();
        for x in 0..buf.area.width {
            let cell = &buf[(x, row)];
            if !matches!(cell.diff_option, CellDiffOption::Skip) {
                s.push_str(cell.symbol());
            }
        }
        s.trim_end().to_owned()
    }

    fn channel_lum(c: u8) -> f64 {
        let s = f64::from(c) / 255.0;
        if s <= 0.03928 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    }

    fn rel_lum((r, g, b): (u8, u8, u8)) -> f64 {
        0.2126 * channel_lum(r) + 0.7152 * channel_lum(g) + 0.0722 * channel_lum(b)
    }

    fn contrast_ratio(a: (u8, u8, u8), b: (u8, u8, u8)) -> f64 {
        let (hi, lo) = (rel_lum(a).max(rel_lum(b)), rel_lum(a).min(rel_lum(b)));
        (hi + 0.05) / (lo + 0.05)
    }

    /// Fixed one-row engine proving `TerminalPaneState` is engine-agnostic.
    struct MockEngine {
        fed: Arc<Mutex<Vec<u8>>>,
        cols: u16,
    }

    impl VtEngine for MockEngine {
        fn feed(&mut self, bytes: &[u8]) {
            self.fed.lock().expect("lock").extend_from_slice(bytes);
        }
        fn drain_replies(&mut self) -> Vec<Vec<u8>> {
            vec![b"reply".to_vec()]
        }
        fn drain_events(&mut self) -> Vec<VtEvent> {
            vec![VtEvent::Bell]
        }
        fn resize(&mut self, cols: u16, _rows: u16) {
            self.cols = cols;
        }
        fn size(&self) -> (u16, u16) {
            (self.cols, 1)
        }
        fn snapshot_viewport(&self) -> VtViewportSnapshot {
            let cells = "abc"
                .chars()
                .map(|c| VtCell {
                    symbol: CellGlyph::from(c),
                    ..VtCell::default()
                })
                .collect();
            VtViewportSnapshot {
                rows: 1,
                cols: 3,
                cells,
                cursor: VtCursor {
                    row: 0,
                    col: 1,
                    visible: true,
                },
                dirty: VtDirtyRows::None,
                in_alt_screen: false,
                scrollback: 0,
            }
        }
        fn tail_lines(&self, _max_lines: usize) -> Vec<String> {
            vec!["abc".into()]
        }
        fn in_alt_screen(&self) -> bool {
            false
        }
        fn bracketed_paste(&self) -> bool {
            true
        }
        fn cursor(&self) -> VtCursor {
            VtCursor {
                row: 0,
                col: 1,
                visible: true,
            }
        }
    }

    #[test]
    fn with_engine_swaps_in_a_custom_engine() {
        let fed = Arc::new(Mutex::new(Vec::new()));
        let mut pane = TerminalPaneState::with_engine(Box::new(MockEngine {
            fed: Arc::clone(&fed),
            cols: 3,
        }));
        pane.process(b"xyz");
        assert_eq!(fed.lock().expect("lock").as_slice(), b"xyz");
        assert_eq!(pane.size(), (1, 3));
        assert_eq!(pane.cursor_position(), (0, 1));
        assert_eq!(pane.contents(), "abc");
        assert_eq!(
            pane.engine().encode_paste("p"),
            b"\x1b[200~p\x1b[201~".to_vec()
        );
        assert_eq!(pane.engine_mut().drain_events(), vec![VtEvent::Bell]);
        assert_eq!(pane.engine_mut().drain_replies(), vec![b"reply".to_vec()]);
        pane.resize(1, 7);
        assert_eq!(pane.size(), (1, 7));

        let mut buf = Buffer::empty(Rect::new(0, 0, 5, 1));
        let cursor = pane.render_into(&mut buf, Rect::new(0, 0, 5, 1));
        assert_eq!(row_text(&buf, 0), "abc");
        assert_eq!(cursor, Some((1, 0)));
    }

    #[test]
    fn default_pane_exposes_default_engine_events() {
        let mut pane = TerminalPaneState::new(3, 10, 0);
        pane.process(b"\x1b]2;t\x07");
        assert_eq!(
            pane.engine_mut().drain_events(),
            vec![VtEvent::TitleChanged("t".into())]
        );
    }

    #[test]
    fn renders_ansi_sgr_colors_and_attributes() {
        let mut pane = TerminalPaneState::new(4, 20, 100);
        pane.process(b"\x1b[1;31mERR\x1b[0m \x1b[3;32mok\x1b[0m");

        let area = Rect::new(0, 0, 20, 4);
        let mut buf = Buffer::empty(area);
        pane.render_into(&mut buf, area);

        assert_eq!(row_text(&buf, 0), "ERR ok");
        let s0 = buf[(0, 0)].style();
        let s4 = buf[(4, 0)].style();
        assert_eq!(s0.fg, Some(Color::Red));
        assert!(s0.add_modifier.contains(Modifier::BOLD));
        assert_eq!(s4.fg, Some(Color::Green));
        assert!(s4.add_modifier.contains(Modifier::ITALIC));
    }

    #[test]
    fn dark_palette_paints_canvas_with_readable_contrast() {
        let mut pane = TerminalPaneState::new(3, 40, 50);
        pane.process(b"\x1b[1;32mCompiling\x1b[0m \x1b[1;33mwarning\x1b[0m \x1b[1;34m-->\x1b[0m");
        let mut buf = Buffer::empty(Rect::new(0, 0, 42, 3));
        pane.render_with_palette(&mut buf, Rect::new(2, 0, 40, 3), TerminalPalette::dark());
        let canvas = Color::Rgb(24, 24, 37);
        for row in 0..3 {
            for col in 2..42 {
                assert_eq!(buf[(col, row)].bg, canvas);
            }
        }
        let rgb = |c: Color| match c {
            Color::Rgb(r, g, b) => (r, g, b),
            Color::Green => (0x23, 0xd1, 0x8b),
            Color::Yellow => (0xf5, 0xf5, 0x43),
            Color::Blue => (0x3b, 0x8e, 0xea),
            other => panic!("unexpected colour {other:?}"),
        };
        for col in 2..30 {
            let cell = &buf[(col, 0)];
            let ratio = contrast_ratio(rgb(cell.fg), rgb(cell.bg));
            assert!(ratio >= 4.5, "contrast {ratio:.2} for {:?}", cell.fg);
        }
    }

    #[test]
    fn default_palette_keeps_reset_background() {
        let mut pane = TerminalPaneState::new(2, 20, 50);
        pane.process(b"$ cargo test");
        let mut buf = Buffer::empty(Rect::new(0, 0, 22, 2));
        pane.render_into(&mut buf, Rect::new(2, 0, 20, 2));
        for row in 0..2 {
            for col in 2..22 {
                assert_eq!(buf[(col, row)].bg, Color::Reset);
            }
        }
    }

    #[test]
    fn cursor_style_patches_visible_live_cursor_cell() {
        let mut pane = TerminalPaneState::new(2, 10, 10);
        pane.process(b"ab");
        let area = Rect::new(0, 0, 10, 2);
        let mut buf = Buffer::empty(area);
        let palette = TerminalPalette::default()
            .with_cursor_style(Style::new().add_modifier(Modifier::REVERSED));
        let cursor = pane.render_with_palette(&mut buf, area, palette);
        assert_eq!(cursor, Some((2, 0)));
        assert!(buf[(2, 0)].modifier.contains(Modifier::REVERSED));
        assert!(!buf[(0, 0)].modifier.contains(Modifier::REVERSED));
    }

    #[test]
    fn renders_full_rgb_and_256_color_via_ratatui_widget() {
        let mut pane = TerminalPaneState::new(3, 20, 50);
        pane.process(b"\x1b[38;2;137;180;250;48;2;30;30;46mRGB\x1b[0m \x1b[38;5;208m256\x1b[0m");

        let mut buf = Buffer::empty(Rect::new(0, 0, 20, 3));
        (&pane).render(Rect::new(2, 1, 16, 2), &mut buf);

        assert_eq!(row_text(&buf, 1), "  RGB 256");
        assert_eq!(buf[(2, 1)].fg, Color::Rgb(137, 180, 250));
        assert_eq!(buf[(2, 1)].bg, Color::Rgb(30, 30, 46));
        assert_eq!(buf[(6, 1)].fg, Color::Indexed(208));
    }

    #[test]
    fn tracks_cursor_placement_and_alternate_screen() {
        let mut pane = TerminalPaneState::new(6, 20, 100);
        pane.process(b"\x1b[3;5HX");
        assert_eq!(pane.cursor_position(), (2, 5));
        assert!(pane.cursor_visible());
        assert!(!pane.alternate_screen());

        let area = Rect::new(0, 0, 20, 6);
        let mut buf = Buffer::empty(area);
        assert_eq!(pane.render_into(&mut buf, area), Some((5, 2)));

        pane.process(b"\x1b[?1049h\x1b[?25l");
        assert!(pane.alternate_screen());
        assert!(!pane.cursor_visible());
        assert_eq!(pane.render_into(&mut buf, area), None);
    }

    #[test]
    fn supports_scrollback_and_resize() {
        let mut pane = TerminalPaneState::new(2, 10, 50);
        pane.process(b"line1\r\nline2\r\nline3\r\nline4");
        assert!(pane.contents().contains("line4"));

        pane.set_scrollback(2);
        assert_eq!(pane.scrollback(), 2);
        assert!(pane.contents().contains("line1") || pane.contents().contains("line2"));

        let area = Rect::new(0, 0, 10, 2);
        let mut buf = Buffer::empty(area);
        assert_eq!(pane.render_into(&mut buf, area), None);

        pane.set_scrollback(0);
        pane.resize(5, 30);
        assert_eq!(pane.size(), (5, 30));
    }

    #[test]
    fn renders_wide_emoji_without_corrupting_alignment() {
        let mut pane = TerminalPaneState::new(1, 12, 10);
        pane.process("🚀✅⚡🪄|end".as_bytes());

        let mut buf = Buffer::empty(Rect::new(0, 0, 14, 1));
        buf[(12, 0)].set_symbol("│");
        pane.render_into(&mut buf, Rect::new(0, 0, 12, 1));

        assert_eq!(buf[(0, 0)].symbol(), "🚀");
        assert!(matches!(buf[(1, 0)].diff_option, CellDiffOption::Skip));
        assert_eq!(buf[(2, 0)].symbol(), "✅");
        assert!(matches!(buf[(3, 0)].diff_option, CellDiffOption::Skip));
        assert_eq!(buf[(4, 0)].symbol(), "⚡");
        assert!(matches!(buf[(5, 0)].diff_option, CellDiffOption::Skip));
        assert_eq!(buf[(6, 0)].symbol(), "🪄");
        assert!(matches!(buf[(7, 0)].diff_option, CellDiffOption::Skip));
        assert_eq!(buf[(8, 0)].symbol(), "|");
        assert_eq!(buf[(12, 0)].symbol(), "│");
        assert_eq!(row_text(&buf, 0), "🚀✅⚡🪄|end│");
    }

    #[test]
    fn wide_glyph_at_last_column_is_cleared_instead_of_overflowing() {
        let mut pane = TerminalPaneState::new(1, 4, 10);
        pane.process("a🚀".as_bytes());
        let mut buf = Buffer::empty(Rect::new(0, 0, 2, 1));
        pane.render_into(&mut buf, Rect::new(0, 0, 2, 1));
        assert_eq!(buf[(0, 0)].symbol(), "a");
        assert_eq!(buf[(1, 0)].symbol(), " ");
    }

    #[test]
    fn encode_key_event_maps_common_keys() {
        assert_eq!(
            encode_key_event(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE)),
            Some(b"a".to_vec())
        );
        assert_eq!(
            encode_key_event(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)),
            Some(vec![3])
        );
        assert_eq!(
            encode_key_event(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::ALT)),
            Some(b"\x1bx".to_vec())
        );
        assert_eq!(
            encode_key_event(KeyEvent::new(
                KeyCode::Char('c'),
                KeyModifiers::CONTROL | KeyModifiers::ALT
            )),
            Some(vec![0x1b, 3])
        );
        assert_eq!(
            encode_key_event(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
            Some(vec![b'\r'])
        );
        assert_eq!(
            encode_key_event(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE)),
            Some(b"\x1b[A".to_vec())
        );
        assert_eq!(
            encode_key_event(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE)),
            Some(b"\x1b[B".to_vec())
        );
        assert_eq!(
            encode_key_event(KeyEvent::new(KeyCode::Right, KeyModifiers::NONE)),
            Some(b"\x1b[C".to_vec())
        );
        assert_eq!(
            encode_key_event(KeyEvent::new(KeyCode::Left, KeyModifiers::NONE)),
            Some(b"\x1b[D".to_vec())
        );
    }

    #[test]
    fn render_neutralizes_bidi_and_osc52() {
        let mut pane = TerminalPaneState::new(2, 36, 10);
        // Adversarial payload: RLO bidi override + OSC 52 clipboard injection.
        pane.process("\x1b[33mAllow\u{202E} spoofing\x1b]52;c;cHduZWQ=\x07\x1b[0m".as_bytes());

        let area = Rect::new(0, 0, 36, 2);
        let mut buf = Buffer::empty(area);
        pane.render_into(&mut buf, area);
        let row0 = row_text(&buf, 0);
        assert!(
            !row0.contains('\u{202E}'),
            "bidi override must be stripped: {row0:?}"
        );
        assert!(
            !row0.contains("]52;"),
            "OSC 52 must not leak as visible text: {row0:?}"
        );
    }

    #[test]
    fn renders_zwj_and_vs16_emoji_preserving_cell_width_and_alignment() {
        let mut pane = TerminalPaneState::new(1, 12, 10);
        pane.process("👩‍💻X".as_bytes());
        let area = Rect::new(0, 0, 12, 1);
        let mut buf = Buffer::empty(area);
        pane.render_into(&mut buf, area);
        assert_eq!(buf[(0, 0)].symbol(), "👩‍💻");
        assert!(matches!(buf[(1, 0)].diff_option, CellDiffOption::Skip));
        assert_eq!(buf[(2, 0)].symbol(), "X");
        assert_eq!(row_text(&buf, 0), "👩‍💻X");

        let mut pane_vs = TerminalPaneState::new(1, 8, 10);
        pane_vs.process("❤\u{FE0F}A".as_bytes());
        let vs_area = Rect::new(0, 0, 8, 1);
        let mut vs_buf = Buffer::empty(vs_area);
        pane_vs.render_into(&mut vs_buf, vs_area);
        let vs_row = row_text(&vs_buf, 0);
        assert!(
            vs_row.contains("❤\u{FE0F}"),
            "VS16 must be preserved: {vs_row:?}"
        );
        assert!(vs_row.contains('A'), "trailing char missing: {vs_row:?}");
    }

    #[test]
    fn sanitize_cell_symbol_strips_leading_joiners_and_falls_back_on_escapes() {
        assert_eq!(sanitize_cell_symbol("\u{200D}A").as_ref(), "A");
        assert_eq!(sanitize_cell_symbol("\u{FE0F}\u{200D}").as_ref(), "");
        assert_eq!(sanitize_cell_symbol("\u{202E}\u{200D}A").as_ref(), "A");
        assert_eq!(
            sanitize_cell_symbol("a\u{200B}\u{200D}b").as_ref(),
            "a\u{200D}b"
        );
        assert_eq!(sanitize_cell_symbol("\x1b[31m👩‍💻\x1b[0m").as_ref(), "👩💻");
        assert_eq!(sanitize_cell_symbol("\u{009B}201~👩‍💻").as_ref(), "👩💻");
        assert_eq!(
            sanitize_cell_symbol("👩\u{200D}💻").as_ref(),
            "👩\u{200D}💻"
        );
        assert_eq!(sanitize_cell_symbol("❤\u{FE0F}").as_ref(), "❤\u{FE0F}");
        assert_eq!(sanitize_cell_symbol("☺\u{FE0E}").as_ref(), "☺\u{FE0E}");
    }

    #[test]
    fn encode_key_event_handles_press_repeat_and_ignores_release() {
        for (code, expected) in [
            (KeyCode::Char('a'), b"a".to_vec()),
            (KeyCode::Enter, vec![b'\r']),
            (KeyCode::Up, b"\x1b[A".to_vec()),
        ] {
            let press = KeyEvent::new_with_kind(code, KeyModifiers::NONE, KeyEventKind::Press);
            let repeat = KeyEvent::new_with_kind(code, KeyModifiers::NONE, KeyEventKind::Repeat);
            let release = KeyEvent::new_with_kind(code, KeyModifiers::NONE, KeyEventKind::Release);
            assert_eq!(encode_key_event(press), Some(expected.clone()));
            assert_eq!(encode_key_event(repeat), Some(expected));
            assert_eq!(encode_key_event(release), None);
        }
    }

    #[test]
    fn left_top_clipping_crops_snapshot_resets_clipped_wide_cont_and_cursor() {
        let mut pane = TerminalPaneState::new(3, 8, 10);
        // Row 0: clipped off the top.
        // Row 1: "a🚀bcde" -> col 0='a', col 1='🚀'(wide), col 2=cont, col 3='b', col 4='c', col 5='d', col 6='e'.
        // Row 2: "01234567" -> cursor lands at (row=2, col=4) => buffer (4, 2).
        pane.process("TOP_ROW_\r\na🚀bcde\r\n01234567\x1b[3;5H".as_bytes());

        let area = Rect::new(0, 0, 8, 3);
        let buf_area = Rect::new(2, 1, 6, 2);
        let mut buf = Buffer::empty(buf_area);
        // Seed stale content at the clipped wide continuation position (x=2, y=1).
        buf[(2, 1)].set_symbol("Z");
        buf[(2, 1)].set_fg(Color::Red);

        let palette = TerminalPalette::default()
            .with_cursor_style(Style::new().add_modifier(Modifier::REVERSED));
        let cursor = pane.render_with_palette(&mut buf, area, palette);

        // Col 2 on row 1 is the clipped continuation half of '🚀' -> reset cleanly to space.
        assert_eq!(buf[(2, 1)].symbol(), " ");
        assert_eq!(buf[(2, 1)].fg, Color::Reset);
        assert!(!matches!(buf[(2, 1)].diff_option, CellDiffOption::Skip));
        assert_eq!(buf[(3, 1)].symbol(), "b");
        assert_eq!(buf[(4, 1)].symbol(), "c");
        assert_eq!(buf[(5, 1)].symbol(), "d");
        assert_eq!(buf[(6, 1)].symbol(), "e");

        // Row 2 cropped at col_off=2 starts at '2'.
        let row2: String = (2..8).map(|x| buf[(x, 2)].symbol()).collect();
        assert_eq!(row2, "234567");

        // Cursor at snapshot (row=2, col=4) maps to buffer (4, 2) and is styled.
        assert_eq!(cursor, Some((4, 2)));
        assert!(buf[(4, 2)].modifier.contains(Modifier::REVERSED));

        // Cursor outside the left/top clip returns None.
        let mut snap = pane.engine().snapshot_viewport();
        snap.cursor = VtCursor {
            row: 0,
            col: 4,
            visible: true,
        };
        assert_eq!(
            render_snapshot_into(&mut buf, area, &snap, TerminalPalette::default()),
            None
        );
        snap.cursor = VtCursor {
            row: 1,
            col: 1,
            visible: true,
        };
        assert_eq!(
            render_snapshot_into(&mut buf, area, &snap, TerminalPalette::default()),
            None
        );
    }
}
