//! Sanitized plain-text output for untrusted terminal content.
//!
//! [`format_plain_sanitized`] renders the active cell grid (viewport, or every
//! retained row with [`FormatScope::All`]) as plain text while stripping
//! content a human looking at the terminal would not see but a text consumer
//! (for example an LLM reading copied output) would:
//!
//! - **Concealed cells:** SGR 8 (`Attr::HIDDEN`) text.
//! - **Low-contrast cells:** text whose resolved foreground/background WCAG 2.x
//!   contrast ratio is below [`PlainFormatOptions::min_contrast_ratio`]
//!   (white-on-white, black-on-black, SGR 7 inverted variants). With no theme
//!   configured both the dark default palette and a black-on-white light theme
//!   are evaluated and the worse ratio wins. On the default `tokyo-night`
//!   palette ANSI 0 (`\x1b[30m`) equals the default background `#1a1b26`
//!   (ratio `1.0`), so ANSI-black text on the default background is stripped.
//! - **Stealth Unicode:** bidi controls (Trojan Source), the Tag block (ASCII
//!   smuggling), variation selectors, and zero-width / `Default_Ignorable` /
//!   `Cf` codepoints. This deliberately also removes ZWJ (`U+200D`) and VS16
//!   (`U+FE0F`), so ZWJ emoji sequences decompose into their component emoji
//!   and emoji-presentation selectors are dropped; plain emoji (`🚀`, `🦀`)
//!   are unaffected.
//! - **Combining-mark spam (Zalgo):** marks beyond
//!   [`PlainFormatOptions::max_combining_per_cell`] per cell.
//! - **OSC 8 hyperlinks:** plain text never emits URIs; linked spans are counted.
//!
//! The scrollback's retained-text API is never consulted: every row is rebuilt
//! from its cells so attributes and colors are available for every row.

use super::document::{FormatCell, FormatDoc, doc_from_all, doc_from_frame};
use super::options::FormatScope;
use crate::cell::{Attr, Rgb};
use crate::palette::Palette;
use crate::protocol::ColorOverrides;
use crate::scrollback::Scrollback;
use crate::snapshot::FrameSnapshot;
use unicode_width::UnicodeWidthChar;

// ---------------------------------------------------------------------------
// Options
// ---------------------------------------------------------------------------

/// Options for [`format_plain_sanitized`].
#[non_exhaustive]
#[derive(Clone, Debug)]
pub struct PlainFormatOptions {
    /// Drop trailing blank cells from hard-ended rows and trailing blank rows. Default: `true`.
    pub trim_trailing_spaces: bool,
    /// Strip cells carrying `Attr::HIDDEN` (SGR 8). Default: `true`.
    pub strip_hidden: bool,
    /// Minimum WCAG 2.x relative luminance contrast ratio (`[1.0, 21.0]`).
    /// Cells whose resolved fg/bg contrast falls below this floor are stripped.
    /// Values `<= 1.0` (or NaN) disable contrast stripping. Default: `1.5`.
    pub min_contrast_ratio: f32,
    /// Optional explicit palette for resolving indexed/ANSI colors. When set it
    /// replaces the frame's application color overrides.
    pub palette: Option<Palette>,
    /// Optional explicit default foreground RGB (used for `Rgb::DEFAULT_FG`).
    pub default_fg: Option<Rgb>,
    /// Optional explicit default background RGB (used for `Rgb::DEFAULT_BG`).
    pub default_bg: Option<Rgb>,
    /// Strip invisible / stealth Unicode codepoints (bidi controls, tag block,
    /// variation selectors, zero-width / Default_Ignorable / Cf). Default: `true`.
    pub strip_invisible_unicode: bool,
    /// Maximum combining marks retained per cell. Excess marks are dropped. Default: `4`.
    pub max_combining_per_cell: usize,
    /// Count & strip OSC 8 hyperlink metadata (plain text never emits URIs). Default: `true`.
    pub strip_hyperlinks: bool,
}

impl Default for PlainFormatOptions {
    fn default() -> Self {
        Self {
            trim_trailing_spaces: true,
            strip_hidden: true,
            min_contrast_ratio: 1.5,
            palette: None,
            default_fg: None,
            default_bg: None,
            strip_invisible_unicode: true,
            max_combining_per_cell: 4,
            strip_hyperlinks: true,
        }
    }
}

fn palette_eq(a: &Palette, b: &Palette) -> bool {
    a.name == b.name
        && a.fg == b.fg
        && a.bg == b.bg
        && a.cursor == b.cursor
        && a.cursor_text == b.cursor_text
        && a.selection_fg == b.selection_fg
        && a.selection_bg == b.selection_bg
        && a.chrome_fg == b.chrome_fg
        && a.chrome_bg == b.chrome_bg
        && a.chrome_active == b.chrome_active
        && a.ansi == b.ansi
}

// `Palette` has no `PartialEq`; compare its fields explicitly.
impl PartialEq for PlainFormatOptions {
    fn eq(&self, other: &Self) -> bool {
        let palettes_eq = match (&self.palette, &other.palette) {
            (Some(a), Some(b)) => palette_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        palettes_eq
            && self.trim_trailing_spaces == other.trim_trailing_spaces
            && self.strip_hidden == other.strip_hidden
            && self.min_contrast_ratio == other.min_contrast_ratio
            && self.default_fg == other.default_fg
            && self.default_bg == other.default_bg
            && self.strip_invisible_unicode == other.strip_invisible_unicode
            && self.max_combining_per_cell == other.max_combining_per_cell
            && self.strip_hyperlinks == other.strip_hyperlinks
    }
}

impl PlainFormatOptions {
    /// Returns the default options (same as [`Default::default`]).
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets [`Self::trim_trailing_spaces`].
    pub fn with_trim_trailing_spaces(mut self, v: bool) -> Self {
        self.trim_trailing_spaces = v;
        self
    }

    /// Sets [`Self::strip_hidden`].
    pub fn with_strip_hidden(mut self, v: bool) -> Self {
        self.strip_hidden = v;
        self
    }

    /// Sets [`Self::min_contrast_ratio`]; `<= 1.0` disables contrast stripping.
    pub fn with_min_contrast_ratio(mut self, ratio: f32) -> Self {
        self.min_contrast_ratio = ratio;
        self
    }

    /// Sets an explicit [`Self::palette`] (an explicitly configured theme).
    pub fn with_palette(mut self, palette: Palette) -> Self {
        self.palette = Some(palette);
        self
    }

    /// Sets explicit default foreground and background colors (an explicitly
    /// configured theme), e.g. a light theme's `(black, white)` pair.
    pub fn with_default_colors(mut self, fg: Rgb, bg: Rgb) -> Self {
        self.default_fg = Some(fg);
        self.default_bg = Some(bg);
        self
    }

    /// Sets [`Self::strip_invisible_unicode`].
    pub fn with_strip_invisible_unicode(mut self, v: bool) -> Self {
        self.strip_invisible_unicode = v;
        self
    }

    /// Sets [`Self::max_combining_per_cell`].
    pub fn with_max_combining_per_cell(mut self, max: usize) -> Self {
        self.max_combining_per_cell = max;
        self
    }

    /// Sets [`Self::strip_hyperlinks`].
    pub fn with_strip_hyperlinks(mut self, v: bool) -> Self {
        self.strip_hyperlinks = v;
        self
    }
}

// ---------------------------------------------------------------------------
// Report
// ---------------------------------------------------------------------------

/// What [`format_plain_sanitized`] removed. Counters are mutually exclusive:
/// a cell stripped as hidden or low-contrast is not also scanned for codepoints.
#[non_exhaustive]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SanitizationReport {
    /// Cells stripped because `Attr::HIDDEN` (SGR 8) was set.
    pub hidden_cells_stripped: usize,
    /// Cells stripped because resolved fg/bg WCAG contrast was `< min_contrast_ratio`.
    pub low_contrast_cells_stripped: usize,
    /// Other invisible / zero-width / Default_Ignorable / Cf codepoints stripped.
    pub invisible_codepoints_stripped: usize,
    /// Bidi override/isolate/mark codepoints stripped (`U+202A..=U+202E`, `U+2066..=U+2069`, `U+061C`, `U+200E..=U+200F`).
    pub bidi_controls_stripped: usize,
    /// Unicode Tag block codepoints stripped (`U+E0000..=U+E007F`).
    pub tag_codepoints_stripped: usize,
    /// Variation Selectors stripped (`U+FE00..=U+FE0F`, `U+E0100..=U+E01EF`).
    pub variation_selectors_stripped: usize,
    /// Excess combining marks dropped beyond `max_combining_per_cell`.
    pub combining_marks_trimmed: usize,
    /// OSC 8 hyperlink spans/cells stripped (URIs are never emitted in plain text).
    pub hyperlinks_stripped: usize,
}

impl SanitizationReport {
    /// Returns `true` if any stealth or concealed content was detected and
    /// stripped (including OSC 8 hyperlink metadata).
    pub fn had_stealth_content(&self) -> bool {
        self.total_stripped() > 0
    }

    /// Total count of stripped items across all mutually-exclusive counters.
    pub fn total_stripped(&self) -> usize {
        self.hidden_cells_stripped
            + self.low_contrast_cells_stripped
            + self.invisible_codepoints_stripped
            + self.bidi_controls_stripped
            + self.tag_codepoints_stripped
            + self.variation_selectors_stripped
            + self.combining_marks_trimmed
            + self.hyperlinks_stripped
    }
}

// ---------------------------------------------------------------------------
// WCAG 2.x contrast
// ---------------------------------------------------------------------------

fn srgb_channel_to_linear(c: u8) -> f64 {
    let c = f64::from(c) / 255.0;
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// WCAG 2.x relative luminance of a direct sRGB color (`0.0..=1.0`).
pub(super) fn relative_luminance(c: Rgb) -> f64 {
    0.2126 * srgb_channel_to_linear(c.r())
        + 0.7152 * srgb_channel_to_linear(c.g())
        + 0.0722 * srgb_channel_to_linear(c.b())
}

/// WCAG 2.x contrast ratio between two direct sRGB colors (`1.0..=21.0`).
pub(super) fn contrast_ratio(a: Rgb, b: Rgb) -> f64 {
    let (la, lb) = (relative_luminance(a), relative_luminance(b));
    let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

/// One default-color theme cells are evaluated against.
struct Theme<'a> {
    pal: Palette,
    /// Application overrides for indexed colors `>= 16` (only without an explicit palette).
    overrides: Option<&'a ColorOverrides>,
    fg: Rgb,
    bg: Rgb,
}

impl Theme<'_> {
    fn resolve(&self, c: Rgb) -> Rgb {
        if c == Rgb::DEFAULT_FG {
            return self.fg;
        }
        if c == Rgb::DEFAULT_BG {
            return self.bg;
        }
        match (c.ansi_index(), self.overrides) {
            (Some(i), Some(o)) => o.indexed(&self.pal, i),
            (Some(i), None) => self.pal.indexed(i),
            (None, _) => c,
        }
    }

    fn contrast(&self, cell: &FormatCell<'_>) -> f64 {
        let mut fg = self.resolve(cell.cell.fg);
        let mut bg = self.resolve(cell.cell.bg);
        if cell.cell.attrs.contains(Attr::INVERSE) {
            std::mem::swap(&mut fg, &mut bg);
        }
        contrast_ratio(fg, bg)
    }
}

/// Dark (and, with no configured theme, light) themes to evaluate.
struct Themes<'a> {
    primary: Theme<'a>,
    light: Option<Theme<'a>>,
}

impl<'a> Themes<'a> {
    /// `base` is the terminal's configured palette; application overrides
    /// (OSC 4/10/11) layer over it. An explicit `opts.palette` wins.
    fn new(doc: &FormatDoc<'a>, base: &Palette, opts: &PlainFormatOptions) -> Self {
        let doc_pal = doc.overrides.map_or(*base, |o| o.palette(*base));
        let configured =
            opts.palette.is_some() || opts.default_fg.is_some() || opts.default_bg.is_some();
        if configured {
            let (pal, overrides) = match opts.palette {
                Some(p) => (p, None),
                None => (doc_pal, doc.overrides),
            };
            Self {
                primary: Theme {
                    pal,
                    overrides,
                    fg: opts.default_fg.unwrap_or(pal.fg),
                    bg: opts.default_bg.unwrap_or(pal.bg),
                },
                light: None,
            }
        } else {
            Self {
                primary: Theme {
                    pal: doc_pal,
                    overrides: doc.overrides,
                    fg: doc_pal.fg,
                    bg: doc_pal.bg,
                },
                light: Some(Theme {
                    pal: doc_pal,
                    overrides: doc.overrides,
                    fg: Rgb::BLACK,
                    bg: Rgb::WHITE,
                }),
            }
        }
    }

    /// Worst-case contrast of `cell` across the evaluated themes.
    fn contrast(&self, cell: &FormatCell<'_>) -> f64 {
        let dark = self.primary.contrast(cell);
        let uses_default = matches!(cell.cell.fg, Rgb::DEFAULT_FG | Rgb::DEFAULT_BG)
            || matches!(cell.cell.bg, Rgb::DEFAULT_FG | Rgb::DEFAULT_BG);
        match &self.light {
            Some(light) if uses_default => dark.min(light.contrast(cell)),
            _ => dark,
        }
    }
}

// ---------------------------------------------------------------------------
// Unicode classification
// ---------------------------------------------------------------------------

/// Stealth codepoint classes, in report-counter order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Stealth {
    Bidi,
    Tag,
    VariationSelector,
    Invisible,
}

/// Classifies `c` against the locked stealth-codepoint list.
pub(super) fn classify(c: char) -> Option<Stealth> {
    match u32::from(c) {
        0x061C | 0x200E..=0x200F | 0x202A..=0x202E | 0x2066..=0x2069 => Some(Stealth::Bidi),
        0xE0000..=0xE007F => Some(Stealth::Tag),
        0xFE00..=0xFE0F | 0xE0100..=0xE01EF => Some(Stealth::VariationSelector),
        // Zero-width, Default_Ignorable_Code_Point and Cf (format) codepoints.
        0x00AD
        | 0x034F
        | 0x0600..=0x0605
        | 0x06DD
        | 0x070F
        | 0x0890..=0x0891
        | 0x08E2
        | 0x115F..=0x1160
        | 0x17B4..=0x17B5
        | 0x180B..=0x180F
        | 0x200B..=0x200D
        | 0x2060..=0x2065
        | 0x206A..=0x206F
        | 0x3164
        | 0xFEFF
        | 0xFFA0
        | 0xFFF0..=0xFFFB
        | 0x110BD
        | 0x110CD
        | 0x13430..=0x1343F
        | 0x1BCA0..=0x1BCA3
        | 0x1D173..=0x1D17A
        | 0xE0080..=0xE00FF
        | 0xE01F0..=0xE0FFF => Some(Stealth::Invisible),
        _ => None,
    }
}

/// A non-base, zero-width extending codepoint (combining mark) that is not a
/// stealth codepoint.
fn is_combining(c: char) -> bool {
    classify(c).is_none() && UnicodeWidthChar::width(c) == Some(0)
}

/// Sanitizes the text of one cell into `out`, updating `report`.
pub(super) fn sanitize_text(
    text: &str,
    opts: &PlainFormatOptions,
    report: &mut SanitizationReport,
    out: &mut String,
) {
    let mut combining = 0usize;
    for (i, c) in text.chars().enumerate() {
        if opts.strip_invisible_unicode {
            match classify(c) {
                Some(Stealth::Bidi) => {
                    report.bidi_controls_stripped += 1;
                    continue;
                }
                Some(Stealth::Tag) => {
                    report.tag_codepoints_stripped += 1;
                    continue;
                }
                Some(Stealth::VariationSelector) => {
                    report.variation_selectors_stripped += 1;
                    continue;
                }
                Some(Stealth::Invisible) => {
                    report.invisible_codepoints_stripped += 1;
                    continue;
                }
                None => {}
            }
        }
        if i > 0 && is_combining(c) {
            combining += 1;
            if combining > opts.max_combining_per_cell {
                report.combining_marks_trimmed += 1;
                continue;
            }
        }
        out.push(c);
    }
}

/// `true` when `text` has something a viewer would see as ink. Combining
/// marks render ink even on a whitespace base (`' '` + `U+0301`), so they
/// count; only whitespace and stealth codepoints do not.
fn has_visible_ink(text: &str) -> bool {
    text.chars()
        .any(|c| !c.is_whitespace() && classify(c).is_none())
}

// ---------------------------------------------------------------------------
// Emission
// ---------------------------------------------------------------------------

/// Formats the active cell grid of `sb` as sanitized plain text.
///
/// [`FormatScope::Viewport`] formats the visible screen; [`FormatScope::All`]
/// formats every retained row (history, screen and reflow tail) from cells,
/// never from the retained-text API, so history rows are sanitized too.
/// Soft-wrapped rows are joined, hard rows end with `\n`, and the output has
/// no trailing newline. Stripped hidden / low-contrast cells become spaces
/// (one per column) so neighbouring visible words never merge.
pub fn format_plain_sanitized(
    sb: &Scrollback,
    scope: FormatScope,
    opts: &PlainFormatOptions,
) -> (String, SanitizationReport) {
    match scope {
        FormatScope::Viewport => {
            let (cols, rows) = sb.dimensions();
            let mut frame = FrameSnapshot::empty(cols, rows);
            sb.snapshot_viewport(&mut frame);
            sanitize_doc(&doc_from_frame(&frame), sb.palette(), opts)
        }
        FormatScope::All => sanitize_doc(&doc_from_all(sb), sb.palette(), opts),
    }
}

/// One emitted cell: its sanitized text and whether it counts as blank.
struct OutCell {
    text: String,
    blank: bool,
}

fn count_link_spans(cells: &[FormatCell<'_>]) -> usize {
    let mut spans = 0;
    let mut prev: Option<usize> = None;
    for c in cells {
        if c.link.is_some() && c.link != prev {
            spans += 1;
        }
        prev = c.link;
    }
    spans
}

fn sanitize_cell(
    c: &FormatCell<'_>,
    themes: &Themes<'_>,
    opts: &PlainFormatOptions,
    report: &mut SanitizationReport,
) -> OutCell {
    let mut glyph = [0u8; 4];
    let raw: &str = match (c.text.as_deref(), c.cell.ch) {
        (Some(t), _) => t,
        (None, 0) => " ",
        (None, _) => c.cell.glyph().encode_utf8(&mut glyph),
    };
    if raw == " " {
        return OutCell {
            text: String::from(" "),
            blank: true,
        };
    }
    if has_visible_ink(raw) {
        let cols = if c.cell.attrs.contains(Attr::WIDE) {
            2
        } else {
            1
        };
        let concealed = if opts.strip_hidden && c.cell.attrs.contains(Attr::HIDDEN) {
            report.hidden_cells_stripped += 1;
            true
        } else if f64::from(opts.min_contrast_ratio) > 1.0
            && themes.contrast(c) < f64::from(opts.min_contrast_ratio)
        {
            report.low_contrast_cells_stripped += 1;
            true
        } else {
            false
        };
        if concealed {
            return OutCell {
                text: " ".repeat(cols),
                blank: true,
            };
        }
    }
    let mut text = String::with_capacity(raw.len());
    sanitize_text(raw, opts, report, &mut text);
    let blank = text.chars().all(|ch| ch == ' ');
    OutCell { text, blank }
}

fn sanitize_doc(
    doc: &FormatDoc<'_>,
    base: &Palette,
    opts: &PlainFormatOptions,
) -> (String, SanitizationReport) {
    let themes = Themes::new(doc, base, opts);
    let mut report = SanitizationReport::default();
    let mut rows: Vec<(Vec<OutCell>, bool)> = Vec::with_capacity(doc.rows.len());
    for row in &doc.rows {
        if opts.strip_hyperlinks {
            report.hyperlinks_stripped += count_link_spans(&row.cells);
        }
        let mut cells: Vec<OutCell> = row
            .cells
            .iter()
            .filter(|c| !c.cell.attrs.contains(Attr::WIDE_CONT))
            .map(|c| sanitize_cell(c, &themes, opts, &mut report))
            .collect();
        if opts.trim_trailing_spaces && !row.wrapped {
            while cells.last().is_some_and(|c| c.blank) {
                cells.pop();
            }
        }
        rows.push((cells, row.wrapped));
    }
    if opts.trim_trailing_spaces {
        while rows
            .last()
            .is_some_and(|(cells, wrapped)| cells.is_empty() && !wrapped)
        {
            rows.pop();
        }
    }
    let mut out = String::new();
    let last = rows.len();
    for (i, (cells, wrapped)) in rows.iter().enumerate() {
        for c in cells {
            out.push_str(&c.text);
        }
        if !wrapped && i + 1 < last {
            out.push('\n');
        }
    }
    (out, report)
}
