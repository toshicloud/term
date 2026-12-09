//! Shared document layout: rows, cells and hard line ends.

use super::document::{FormatCell, FormatDoc};
use super::html::emit_html;
use super::options::{FormatKind, FormatOptions};
use super::plain::emit_plain;
use super::vt::emit_vt;
use crate::cell::Attr;
use crate::cell::Rgb;
use crate::cell::Underline;

// ---------------------------------------------------------------------------
// Style
// ---------------------------------------------------------------------------

const VISUAL_FLAGS: u32 = Attr::BOLD
    | Attr::DIM
    | Attr::ITALIC
    | Attr::BLINK
    | Attr::INVERSE
    | Attr::HIDDEN
    | Attr::STRIKE
    | Attr::OVERLINE;

/// Everything about a cell that changes how it is painted (not its text).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Style {
    pub(super) fg: Rgb,
    pub(super) bg: Rgb,
    pub(super) flags: u32,
    pub(super) underline: Underline,
    pub(super) underline_color: Option<Rgb>,
}

impl Style {
    pub(super) const DEFAULT: Self = Self {
        fg: Rgb::DEFAULT_FG,
        bg: Rgb::DEFAULT_BG,
        flags: 0,
        underline: Underline::None,
        underline_color: None,
    };

    pub(super) fn of(c: &FormatCell<'_>) -> Self {
        let underline = c.cell.attrs.underline();
        Self {
            fg: c.cell.fg,
            bg: c.cell.bg,
            flags: c.cell.attrs.0 & VISUAL_FLAGS,
            underline,
            underline_color: if underline == Underline::None {
                None
            } else {
                c.underline_color
            },
        }
    }
}

pub(super) fn cell_char(c: &FormatCell<'_>) -> char {
    match c.cell.ch {
        0 => ' ',
        _ => c.cell.glyph(),
    }
}

pub(super) fn push_cell_text(out: &mut String, c: &FormatCell<'_>) {
    match c.text.as_deref() {
        Some(t) => out.push_str(t),
        None => out.push(cell_char(c)),
    }
}

// ---------------------------------------------------------------------------
// Shared layout: trimming
// ---------------------------------------------------------------------------

fn is_blank_for(c: &FormatCell<'_>, kind: FormatKind) -> bool {
    if c.text.is_some() || !matches!(c.cell.ch, 0 | 0x20) {
        return false;
    }
    if kind == FormatKind::Plain {
        return true;
    }
    c.link.is_none()
        && c.cell.bg == Rgb::DEFAULT_BG
        && c.cell.attrs.0 & (Attr::INVERSE | Attr::UNDERLINE | Attr::STRIKE | Attr::OVERLINE) == 0
}

/// Number of cells of each emitted row (trailing blank rows are dropped).
fn layout(doc: &FormatDoc<'_>, opts: &FormatOptions) -> Vec<usize> {
    let mut ends: Vec<usize> = doc
        .rows
        .iter()
        .map(|row| {
            let mut end = row.cells.len();
            if opts.trim_trailing_spaces && !row.wrapped {
                while end > 0 && is_blank_for(&row.cells[end - 1], opts.kind) {
                    end -= 1;
                }
            }
            end
        })
        .collect();
    if opts.trim_trailing_spaces {
        while let Some(&0) = ends.last() {
            let last = ends.len() - 1;
            if doc.rows[last].wrapped {
                break;
            }
            ends.pop();
        }
    }
    ends
}

pub(super) fn format_doc(doc: &FormatDoc<'_>, opts: &FormatOptions) -> String {
    let ends = layout(doc, opts);
    match opts.kind {
        FormatKind::Plain => emit_plain(doc, &ends),
        FormatKind::Vt => emit_vt(doc, &ends),
        FormatKind::Html => emit_html(doc, &ends, opts),
    }
}
