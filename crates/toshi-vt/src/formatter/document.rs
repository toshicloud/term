//! Formats a scrollback viewport or its retained text into an output flavour.

use super::history::format_history;
use super::layout::format_doc;
use super::options::{FormatKind, FormatOptions, FormatScope};
use crate::cell::Cell;
use crate::cell::Rgb;
use crate::protocol::ColorOverrides;
use crate::scrollback::Scrollback;
use crate::snapshot::{FrameSnapshot, underline_color_at};
use std::borrow::Cow;

/// Formats `scrollback` according to `opts`.
///
/// Viewport output has no trailing newline. With [`FormatScope::All`] and no
/// trimming the retained text is returned verbatim (one `\n` per hard row).
pub fn format_scrollback(scrollback: &Scrollback, opts: &FormatOptions) -> String {
    match opts.scope {
        FormatScope::Viewport => {
            let (cols, rows) = scrollback.dimensions();
            let mut frame = FrameSnapshot::empty(cols, rows);
            scrollback.snapshot_viewport(&mut frame);
            format_snapshot(&frame, opts)
        }
        FormatScope::All => match opts.kind {
            FormatKind::Plain => format_history(&scrollback.history_text(), opts),
            FormatKind::Vt | FormatKind::Html => format_doc(&doc_from_all(scrollback), opts),
        },
    }
}

/// Formats the viewport rows of `frame`.
pub(crate) fn format_snapshot(frame: &FrameSnapshot, opts: &FormatOptions) -> String {
    let doc = doc_from_frame(frame);
    format_doc(&doc, opts)
}

// ---------------------------------------------------------------------------
// Document model
// ---------------------------------------------------------------------------

pub(super) struct FormatCell<'a> {
    pub(super) cell: Cell,
    pub(super) text: Option<Cow<'a, str>>,
    pub(super) underline_color: Option<Rgb>,
    pub(super) link: Option<usize>,
}

pub(super) struct FormatRow<'a> {
    pub(super) cells: Vec<FormatCell<'a>>,
    pub(super) wrapped: bool,
}

pub(super) struct FormatLink<'a> {
    pub(super) uri: Cow<'a, str>,
    pub(super) id: Option<Cow<'a, str>>,
}

pub(super) struct FormatDoc<'a> {
    pub(super) rows: Vec<FormatRow<'a>>,
    pub(super) links: Vec<FormatLink<'a>>,
    pub(super) overrides: Option<&'a ColorOverrides>,
}

pub(super) fn doc_from_frame(frame: &FrameSnapshot) -> FormatDoc<'_> {
    let cols = usize::from(frame.cols);
    let rows = usize::from(frame.rows);
    let mut texts: Vec<Option<Cow<'_, str>>> = vec![None; cols * rows];
    for g in &frame.graphemes {
        let (r, c) = (usize::from(g.row), usize::from(g.col));
        if r < rows && c < cols {
            texts[r * cols + c] = Some(Cow::Borrowed(&*g.text));
        }
    }

    let mut links: Vec<FormatLink<'_>> = Vec::new();
    let mut link_of: Vec<Option<usize>> = vec![None; cols * rows];
    for span in &frame.hyperlinks {
        let r = usize::from(span.row);
        if r >= rows {
            continue;
        }
        let id = span.id.as_deref();
        let existing = id.and_then(|id| {
            links
                .iter()
                .position(|l| l.id.as_deref() == Some(id) && l.uri == span.uri)
        });
        let idx = existing.unwrap_or_else(|| {
            links.push(FormatLink {
                uri: Cow::Borrowed(&span.uri),
                id: id.map(Cow::Borrowed),
            });
            links.len() - 1
        });
        let end = usize::from(span.end_col).min(cols);
        for c in usize::from(span.start_col)..end {
            link_of[r * cols + c] = Some(idx);
        }
    }

    let mut out_rows = Vec::with_capacity(rows);
    for r in 0..rows {
        let mut cells = Vec::with_capacity(cols);
        for c in 0..cols {
            let i = r * cols + c;
            let Some(cell) = frame.cells.get(i).copied() else {
                break;
            };
            cells.push(FormatCell {
                cell,
                text: texts[i].take(),
                underline_color: u16::try_from(c)
                    .ok()
                    .zip(u16::try_from(r).ok())
                    .and_then(|(c, r)| underline_color_at(&frame.underline_colors, c, r)),
                link: link_of[i],
            });
        }
        out_rows.push(FormatRow {
            cells,
            wrapped: frame.wrapped_rows.get(r).copied().unwrap_or(false),
        });
    }

    FormatDoc {
        rows: out_rows,
        links,
        overrides: frame.colors.as_deref(),
    }
}

/// Builds the document for every retained row: history, screen and reflow
/// tail, with the same per-cell styling the viewport carries.
pub(super) fn doc_from_all(scrollback: &Scrollback) -> FormatDoc<'_> {
    let mut rows: Vec<FormatRow<'_>> = Vec::new();
    let mut links: Vec<FormatLink<'_>> = Vec::new();
    scrollback.for_each_all_rows(&mut |view| {
        let cols = view.cells.len();
        let mut link_of: Vec<Option<usize>> = Vec::new();
        if !view.links.is_empty() {
            link_of.resize(cols, None);
            for span in view.links {
                let id = span.id.as_deref();
                let existing = id.and_then(|id| {
                    links
                        .iter()
                        .position(|l| l.id.as_deref() == Some(id) && l.uri == span.uri)
                });
                let idx = existing.unwrap_or_else(|| {
                    links.push(FormatLink {
                        uri: Cow::Owned(span.uri.clone()),
                        id: id.map(|id| Cow::Owned(id.to_owned())),
                    });
                    links.len() - 1
                });
                let end = usize::from(span.end_col).min(cols);
                for slot in link_of
                    .iter_mut()
                    .take(end)
                    .skip(usize::from(span.start_col))
                {
                    *slot = Some(idx);
                }
            }
        }
        let cells = view
            .cells
            .iter()
            .enumerate()
            .map(|(c, cell)| FormatCell {
                cell: *cell,
                text: view
                    .clusters
                    .get(&c)
                    .map(|text| Cow::Owned(text.to_string())),
                underline_color: view.underline.get(&c).copied(),
                link: link_of.get(c).copied().flatten(),
            })
            .collect();
        rows.push(FormatRow {
            cells,
            wrapped: view.wrapped,
        });
    });
    FormatDoc {
        rows,
        links,
        overrides: scrollback.color_overrides(),
    }
}
