//! SGR pen state and color parameter parsing.

use crate::{Attr, Cell, Rgb, Underline};

use crate::scrollback::Scrollback;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Pen {
    pub(crate) fg: Rgb,
    pub(crate) bg: Rgb,
    pub(crate) attrs: Attr,
    /// Explicit underline color. `None` follows painted fg (SGR 59 / default).
    pub(crate) underline: Option<Rgb>,
}

impl Default for Pen {
    fn default() -> Self {
        Self {
            fg: Rgb::DEFAULT_FG,
            bg: Rgb::DEFAULT_BG,
            attrs: Attr::empty(),
            underline: None,
        }
    }
}

impl Pen {
    pub(crate) fn cell_space(self) -> Cell {
        Cell {
            ch: b' ' as u32,
            fg: self.fg,
            bg: self.bg,
            attrs: Attr::empty(),
        }
    }
}

/// One decoded SGR (Select Graphic Rendition) attribute change.
///
/// Colors are the same raw [`Rgb`] values stored in cells: [`Rgb::from_ansi`]
/// for palette indices, [`Rgb::new`] for direct color, and the
/// [`Rgb::DEFAULT_FG`] / [`Rgb::DEFAULT_BG`] sentinels for the defaults.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(
    unreachable_pub,
    reason = "re-exported from the crate root when the module wiring lands"
)]
pub enum SgrAttr {
    /// SGR 0 (or an empty parameter list): reset every attribute and color.
    Reset,
    /// SGR 1.
    Bold,
    /// SGR 2.
    Dim,
    /// SGR 3.
    Italic,
    /// SGR 4, 4:n or 21: underline with the given style.
    Underline(Underline),
    /// SGR 5 or 6.
    Blink,
    /// SGR 7.
    Inverse,
    /// SGR 8.
    Hidden,
    /// SGR 9.
    Strike,
    /// SGR 53.
    Overline,
    /// SGR 22: neither bold nor dim.
    NormalIntensity,
    /// SGR 23.
    NotItalic,
    /// SGR 24 or 4:0.
    NotUnderline,
    /// SGR 25.
    NotBlink,
    /// SGR 27.
    NotInverse,
    /// SGR 28.
    NotHidden,
    /// SGR 29.
    NotStrike,
    /// SGR 55.
    NotOverline,
    /// SGR 30-37, 90-97 or 38 with an indexed or direct color.
    Fg(Rgb),
    /// SGR 39.
    DefaultFg,
    /// SGR 40-47, 100-107 or 48 with an indexed or direct color.
    Bg(Rgb),
    /// SGR 49.
    DefaultBg,
    /// SGR 58 with an indexed or direct color.
    UnderlineColor(Rgb),
    /// SGR 59.
    DefaultUnderlineColor,
}

impl Pen {
    /// Apply one decoded attribute change to the pen.
    pub(crate) fn apply(&mut self, attr: SgrAttr) {
        match attr {
            SgrAttr::Reset => *self = Pen::default(),
            SgrAttr::Bold => self.attrs.insert(Attr::BOLD),
            SgrAttr::Dim => self.attrs.insert(Attr::DIM),
            SgrAttr::Italic => self.attrs.insert(Attr::ITALIC),
            SgrAttr::Underline(style) => self.attrs.set_underline(style),
            SgrAttr::Blink => self.attrs.insert(Attr::BLINK),
            SgrAttr::Inverse => self.attrs.insert(Attr::INVERSE),
            SgrAttr::Hidden => self.attrs.insert(Attr::HIDDEN),
            SgrAttr::Strike => self.attrs.insert(Attr::STRIKE),
            SgrAttr::Overline => self.attrs.insert(Attr::OVERLINE),
            SgrAttr::NormalIntensity => {
                self.attrs.remove(Attr::BOLD);
                self.attrs.remove(Attr::DIM);
            }
            SgrAttr::NotItalic => self.attrs.remove(Attr::ITALIC),
            SgrAttr::NotUnderline => self.attrs.set_underline(Underline::None),
            SgrAttr::NotBlink => self.attrs.remove(Attr::BLINK),
            SgrAttr::NotInverse => self.attrs.remove(Attr::INVERSE),
            SgrAttr::NotHidden => self.attrs.remove(Attr::HIDDEN),
            SgrAttr::NotStrike => self.attrs.remove(Attr::STRIKE),
            SgrAttr::NotOverline => self.attrs.remove(Attr::OVERLINE),
            SgrAttr::Fg(rgb) => self.fg = rgb,
            SgrAttr::DefaultFg => self.fg = Rgb::DEFAULT_FG,
            SgrAttr::Bg(rgb) => self.bg = rgb,
            SgrAttr::DefaultBg => self.bg = Rgb::DEFAULT_BG,
            // Store raw none/palette/rgb (not resolved) even if underline
            // style is off — Kitty placeholders read this as placement id.
            SgrAttr::UnderlineColor(rgb) => self.underline = Some(rgb),
            SgrAttr::DefaultUnderlineColor => self.underline = None,
        }
    }
}

impl Scrollback {
    pub(crate) fn apply_sgr(&mut self, params: &[i32], colon_after: u16) {
        let mut pen = self.pen;
        walk_sgr(params, colon_after, &mut |attr| pen.apply(attr));
        self.pen = pen;
    }
}

/// Decode an SGR parameter list into attribute changes.
///
/// `colon_after` is a bitmask: bit `i` set means parameter `i` was followed
/// by `:` (a sub-parameter separator) rather than `;`. An empty list is a
/// reset. This is the single decoder behind the grid's SGR handling.
#[allow(
    unreachable_pub,
    reason = "re-exported from the crate root when the module wiring lands"
)]
pub fn parse_sgr_with_seps(params: &[i32], colon_after: u16) -> Vec<SgrAttr> {
    let mut out = Vec::new();
    walk_sgr(params, colon_after, &mut |attr| out.push(attr));
    out
}

/// Decode a purely semicolon-separated SGR parameter list.
#[allow(
    unreachable_pub,
    dead_code,
    reason = "re-exported from the crate root when the module wiring lands"
)]
pub fn parse_sgr(params: &[i32]) -> Vec<SgrAttr> {
    parse_sgr_with_seps(params, 0)
}

/// The one SGR decoder. Calls `emit` for each attribute change in order and
/// allocates nothing, so the grid's hot path and the standalone parser share it.
fn walk_sgr(params: &[i32], colon_after: u16, emit: &mut dyn FnMut(SgrAttr)) {
    if params.is_empty() {
        emit(SgrAttr::Reset);
        return;
    }
    let mut i = 0;
    while i < params.len() {
        let p = params[i];
        let colon = sgr_colon(colon_after, i);
        // Ghostty sgr.zig L208-235: only 4/38/48/58 may start a colon
        // group. Colon 58 uses the same color parser as 38/48.
        if colon && !matches!(p, 4 | 38 | 48 | 58) {
            i = sgr_colon_end(colon_after, i, params.len()) + 1;
            continue;
        }
        match p {
            0 => emit(SgrAttr::Reset),
            1 => emit(SgrAttr::Bold),
            2 => emit(SgrAttr::Dim),
            3 => emit(SgrAttr::Italic),
            4 => {
                if colon {
                    if i + 1 >= params.len() {
                        // Trailing colon with no sub-param: Ghostty unknown.
                    } else if sgr_colon(colon_after, i + 1) {
                        i = sgr_colon_end(colon_after, i, params.len());
                    } else {
                        i += 1;
                        emit(match underline_from_sub(params[i]) {
                            Underline::None => SgrAttr::NotUnderline,
                            style => SgrAttr::Underline(style),
                        });
                    }
                } else {
                    emit(SgrAttr::Underline(Underline::Single));
                }
            }
            5 | 6 => emit(SgrAttr::Blink),
            7 => emit(SgrAttr::Inverse),
            8 => emit(SgrAttr::Hidden),
            9 => emit(SgrAttr::Strike),
            21 => emit(SgrAttr::Underline(Underline::Double)),
            22 => emit(SgrAttr::NormalIntensity),
            23 => emit(SgrAttr::NotItalic),
            24 => emit(SgrAttr::NotUnderline),
            25 => emit(SgrAttr::NotBlink),
            27 => emit(SgrAttr::NotInverse),
            28 => emit(SgrAttr::NotHidden),
            29 => emit(SgrAttr::NotStrike),
            30..=37 => emit(SgrAttr::Fg(ansi_color((p - 30) as u8, false))),
            38 => match parse_sgr_color(params, i, colon_after) {
                Some((rgb, used)) => {
                    emit(SgrAttr::Fg(rgb));
                    i += used - 1;
                }
                None if colon => i = sgr_colon_end(colon_after, i, params.len()),
                None => {}
            },
            39 => emit(SgrAttr::DefaultFg),
            40..=47 => emit(SgrAttr::Bg(ansi_color((p - 40) as u8, false))),
            48 => match parse_sgr_color(params, i, colon_after) {
                Some((rgb, used)) => {
                    emit(SgrAttr::Bg(rgb));
                    i += used - 1;
                }
                None if colon => i = sgr_colon_end(colon_after, i, params.len()),
                None => {}
            },
            49 => emit(SgrAttr::DefaultBg),
            53 => emit(SgrAttr::Overline),
            55 => emit(SgrAttr::NotOverline),
            // Ghostty sgr.zig 58: same direct/indexed color parse as 38/48.
            58 => match parse_sgr_color(params, i, colon_after) {
                Some((rgb, used)) => {
                    emit(SgrAttr::UnderlineColor(rgb));
                    i += used - 1;
                }
                None if colon => i = sgr_colon_end(colon_after, i, params.len()),
                None => {}
            },
            // Ghostty sgr.zig 59: underline color none (colorToId → 0).
            59 => emit(SgrAttr::DefaultUnderlineColor),
            90..=97 => emit(SgrAttr::Fg(ansi_color((p - 90) as u8, true))),
            100..=107 => emit(SgrAttr::Bg(ansi_color((p - 100) as u8, true))),
            _ => {}
        }
        i += 1;
    }
}

pub(crate) fn ansi_color(idx: u8, bright: bool) -> Rgb {
    let i = if bright { idx + 8 } else { idx };
    Rgb::from_ansi(i)
}

fn underline_from_sub(v: i32) -> Underline {
    match v {
        0 => Underline::None,
        2 => Underline::Double,
        3 => Underline::Curly,
        4 => Underline::Dotted,
        5 => Underline::Dashed,
        _ => Underline::Single,
    }
}

fn sgr_colon(colon_after: u16, i: usize) -> bool {
    i < 16 && colon_after & (1 << i) != 0
}

fn sgr_colon_end(colon_after: u16, start: usize, len: usize) -> usize {
    let mut j = start;
    while j + 1 < len && sgr_colon(colon_after, j) {
        j += 1;
    }
    j
}

fn parse_sgr_color(params: &[i32], i: usize, colon_after: u16) -> Option<(Rgb, usize)> {
    if sgr_colon(colon_after, i) {
        let end = sgr_colon_end(colon_after, i, params.len());
        let used = end - i + 1;
        let g = &params[i..=end];
        if g.len() >= 3 && g[1] == 5 {
            return Some((Rgb::from_ansi(g[2].clamp(0, 255) as u8), used));
        }
        if g.len() >= 5 && g[1] == 2 {
            // 38:2:r:g:b or 38:2::r:g:b / 38:2:cs:r:g:b (Ghostty count 3 vs 4).
            let (r, gch, b) = if g.len() >= 6 {
                (g[3], g[4], g[5])
            } else {
                (g[2], g[3], g[4])
            };
            return Some((
                Rgb::new(
                    r.clamp(0, 255) as u8,
                    gch.clamp(0, 255) as u8,
                    b.clamp(0, 255) as u8,
                ),
                used,
            ));
        }
        return None;
    }
    parse_extended_color(&params[i..])
}

fn parse_extended_color(params: &[i32]) -> Option<(Rgb, usize)> {
    // 38/48 ; 5 ; n    or  38/48 ; 2 ; r ; g ; b
    if params.len() >= 3 && params[1] == 5 {
        let n = params[2].clamp(0, 255) as u8;
        let rgb = Rgb::from_ansi(n);
        return Some((rgb, 3));
    }
    if params.len() >= 5 && params[1] == 2 {
        let r = params[2].clamp(0, 255) as u8;
        let g = params[3].clamp(0, 255) as u8;
        let b = params[4].clamp(0, 255) as u8;
        return Some((Rgb::new(r, g, b), 5));
    }
    None
}

pub(crate) fn param(params: &[i32], i: usize, default: i32) -> i32 {
    params
        .get(i)
        .copied()
        .filter(|&v| v != 0)
        .unwrap_or(default)
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_params_reset() {
        assert_eq!(parse_sgr(&[]), [SgrAttr::Reset]);
        assert_eq!(parse_sgr(&[0]), [SgrAttr::Reset]);
    }

    #[test]
    fn simple_attributes_and_their_negations() {
        assert_eq!(
            parse_sgr(&[1, 2, 3, 4, 5, 7, 8, 9, 53]),
            [
                SgrAttr::Bold,
                SgrAttr::Dim,
                SgrAttr::Italic,
                SgrAttr::Underline(Underline::Single),
                SgrAttr::Blink,
                SgrAttr::Inverse,
                SgrAttr::Hidden,
                SgrAttr::Strike,
                SgrAttr::Overline,
            ]
        );
        assert_eq!(
            parse_sgr(&[22, 23, 24, 25, 27, 28, 29, 55]),
            [
                SgrAttr::NormalIntensity,
                SgrAttr::NotItalic,
                SgrAttr::NotUnderline,
                SgrAttr::NotBlink,
                SgrAttr::NotInverse,
                SgrAttr::NotHidden,
                SgrAttr::NotStrike,
                SgrAttr::NotOverline,
            ]
        );
        assert_eq!(parse_sgr(&[6]), [SgrAttr::Blink]);
        assert_eq!(parse_sgr(&[21]), [SgrAttr::Underline(Underline::Double)]);
    }

    #[test]
    fn ansi_and_bright_colors() {
        assert_eq!(
            parse_sgr(&[31, 42, 91, 102]),
            [
                SgrAttr::Fg(Rgb::from_ansi(1)),
                SgrAttr::Bg(Rgb::from_ansi(2)),
                SgrAttr::Fg(Rgb::from_ansi(9)),
                SgrAttr::Bg(Rgb::from_ansi(10)),
            ]
        );
        assert_eq!(
            parse_sgr(&[39, 49, 59]),
            [
                SgrAttr::DefaultFg,
                SgrAttr::DefaultBg,
                SgrAttr::DefaultUnderlineColor
            ]
        );
    }

    #[test]
    fn semicolon_extended_colors() {
        assert_eq!(
            parse_sgr(&[38, 5, 200, 1]),
            [SgrAttr::Fg(Rgb::from_ansi(200)), SgrAttr::Bold]
        );
        assert_eq!(
            parse_sgr(&[48, 2, 10, 20, 30]),
            [SgrAttr::Bg(Rgb::new(10, 20, 30))]
        );
        assert_eq!(
            parse_sgr(&[58, 2, 1, 2, 3]),
            [SgrAttr::UnderlineColor(Rgb::new(1, 2, 3))]
        );
        // A truncated extended color is dropped; the trailing params are then
        // ordinary attributes (same as the grid always did).
        assert_eq!(parse_sgr(&[38, 2, 1]), [SgrAttr::Dim, SgrAttr::Bold]);
    }

    #[test]
    fn colon_groups() {
        // 4:3 curly underline (colon after param 0).
        assert_eq!(
            parse_sgr_with_seps(&[4, 3], 0b1),
            [SgrAttr::Underline(Underline::Curly)]
        );
        assert_eq!(parse_sgr_with_seps(&[4, 0], 0b1), [SgrAttr::NotUnderline]);
        // 38:2::1:2:3 and 38:2:1:2:3.
        assert_eq!(
            parse_sgr_with_seps(&[38, 2, 0, 1, 2, 3], 0b1_1111),
            [SgrAttr::Fg(Rgb::new(1, 2, 3))]
        );
        assert_eq!(
            parse_sgr_with_seps(&[38, 2, 1, 2, 3], 0b1111),
            [SgrAttr::Fg(Rgb::new(1, 2, 3))]
        );
        // 58:5:9 then a following plain attribute.
        assert_eq!(
            parse_sgr_with_seps(&[58, 5, 9, 1], 0b11),
            [SgrAttr::UnderlineColor(Rgb::from_ansi(9)), SgrAttr::Bold]
        );
        // A colon group on a parameter that cannot take one is skipped whole.
        assert_eq!(parse_sgr_with_seps(&[1, 2, 3], 0b1), [SgrAttr::Italic]);
    }

    #[test]
    fn apply_sgr_matches_the_standalone_parser() {
        let cases: &[(&[i32], u16)] = &[
            (&[1, 3, 4, 38, 5, 99, 48, 2, 4, 5, 6], 0),
            (&[4, 3, 58, 2, 0, 9, 8, 7], 0b111_1101),
            (&[1, 2, 22, 7, 27, 53, 55, 31, 39], 0),
            (&[], 0),
        ];
        for &(params, seps) in cases {
            let mut grid = Scrollback::new(4, 2, 10);
            grid.apply_sgr(params, seps);
            let mut pen = Pen::default();
            for attr in parse_sgr_with_seps(params, seps) {
                pen.apply(attr);
            }
            assert!(grid.pen == pen, "{params:?} / {seps:#b}");
        }
    }
}
