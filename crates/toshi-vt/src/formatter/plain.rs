//! Plain-text output.

use super::document::FormatDoc;
use super::layout::push_cell_text;
use crate::cell::Attr;

// ---------------------------------------------------------------------------
// Plain
// ---------------------------------------------------------------------------

pub(super) fn emit_plain(doc: &FormatDoc<'_>, ends: &[usize]) -> String {
    let mut out = String::new();
    for (i, &end) in ends.iter().enumerate() {
        let row = &doc.rows[i];
        for c in &row.cells[..end] {
            if c.cell.attrs.contains(Attr::WIDE_CONT) {
                continue;
            }
            push_cell_text(&mut out, c);
        }
        if !row.wrapped && i + 1 < ends.len() {
            out.push('\n');
        }
    }
    out
}
