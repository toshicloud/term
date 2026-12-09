//! Replayable VT stream output.

use super::document::FormatDoc;
use super::layout::{Style, push_cell_text};
use super::sgr::write_sgr;
use crate::cell::Attr;

/// URI/id text allowed inside an OSC 8 sequence: no controls, so a hostile
/// link target cannot terminate the sequence early or inject another one.
fn osc8_clean(s: &str, strip_params: bool) -> String {
    s.chars()
        .filter(|c| !c.is_control() && !(strip_params && matches!(c, ';' | ':')))
        .collect()
}

pub(super) fn emit_vt(doc: &FormatDoc<'_>, ends: &[usize]) -> String {
    let mut out = String::new();
    let mut pen = Style::DEFAULT;
    let mut open_link: Option<usize> = None;
    let last = ends.len();
    for (i, &end) in ends.iter().enumerate() {
        let row = &doc.rows[i];
        for c in &row.cells[..end] {
            if c.cell.attrs.contains(Attr::WIDE_CONT) {
                continue;
            }
            let style = Style::of(c);
            if style != pen {
                write_sgr(&mut out, &pen, &style);
                pen = style;
            }
            if c.link != open_link {
                if open_link.is_some() {
                    out.push_str("\x1b]8;;\x1b\\");
                }
                if let Some(l) = c.link.and_then(|l| doc.links.get(l)) {
                    out.push_str("\x1b]8;");
                    if let Some(id) = l.id.as_deref() {
                        out.push_str("id=");
                        out.push_str(&osc8_clean(id, true));
                    }
                    out.push(';');
                    out.push_str(&osc8_clean(&l.uri, false));
                    out.push_str("\x1b\\");
                    open_link = c.link;
                } else {
                    open_link = None;
                }
            }
            push_cell_text(&mut out, c);
        }
        let hard_end = !row.wrapped;
        if hard_end || i + 1 == last {
            if open_link.take().is_some() {
                out.push_str("\x1b]8;;\x1b\\");
            }
            if pen != Style::DEFAULT {
                out.push_str("\x1b[0m");
                pen = Style::DEFAULT;
            }
        }
        if hard_end && i + 1 < last {
            out.push_str("\r\n");
        }
    }
    out
}
