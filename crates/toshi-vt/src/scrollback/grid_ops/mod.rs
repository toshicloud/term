//! Grid editing, modes, screen switching and history import.

use std::sync::Arc;

use crate::{
    Attr, Cell, FrameSnapshot, GraphemeCell, GridPosition, HistoryImport, HistoryImportRejection,
    HistoryImportReport, HistoryLine, MAX_IMPORT_HISTORY_BYTES, MAX_IMPORT_HISTORY_ROWS,
    MouseTracking, UnderlineColor,
};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::scrollback::protocol::split_link;
use crate::scrollback::row::Row;
use crate::scrollback::{LiveScreen, Scrollback, SwitchScreenMode, placeholder};

/// Merge adjacent cells with the same `(uri, id)` into half-open spans.
fn push_row_links(
    out: &mut Vec<crate::HyperlinkSpan>,
    row: u16,
    links: &std::collections::BTreeMap<usize, Arc<str>>,
    cols: usize,
) {
    // (key, start, end) of the span being built.
    let mut open: Option<(&Arc<str>, usize, usize)> = None;
    let mut flush = |open: &mut Option<(&Arc<str>, usize, usize)>| {
        if let Some((key, start, end)) = open.take() {
            let (uri, id) = split_link(key);
            out.push(crate::HyperlinkSpan {
                row,
                start_col: start as u16,
                end_col: end as u16,
                uri: uri.to_string(),
                id: id.map(str::to_string),
            });
        }
    };
    for (&col, key) in links.range(..cols) {
        match &mut open {
            Some((k, _, end)) if *end == col && *k == key => *end = col + 1,
            _ => {
                flush(&mut open);
                open = Some((key, col, col + 1));
            }
        }
    }
    flush(&mut open);
}

/// One retained row (history, screen or reflow tail) with its styling side
/// tables, as seen by the formatter.
pub(crate) struct RowView<'a> {
    /// Cells padded to the grid width.
    pub(crate) cells: &'a [Cell],
    /// The row soft-wraps into the next one.
    pub(crate) wrapped: bool,
    /// Multi-codepoint grapheme text by column.
    pub(crate) clusters: &'a std::collections::BTreeMap<usize, Arc<str>>,
    /// Underline color by column.
    pub(crate) underline: &'a std::collections::BTreeMap<usize, crate::Rgb>,
    /// OSC 8 spans of the row (`row` is always 0).
    pub(crate) links: &'a [crate::HyperlinkSpan],
}

/// DEC private modes saved/restored when XTSAVE/XTRESTORE carry no parameters.
const XT_TRACKED_DEC_MODES: &[i32] = &[
    1, 5, 6, 7, 12, 25, 45, 47, 69, 1000, 1002, 1003, 1004, 1006, 1007, 1016, 1045, 1047, 1048,
    1049, 2004, 2027, 2031, 2048,
];

mod edit;
mod modes;
mod text;
mod view;
mod width;

pub(crate) use text::*;
use width::{cluster_width, is_standalone_base};
