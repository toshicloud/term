//! Row export and case-insensitive search over history and screen.

use crate::{Attr, SearchHit, SearchRow};

use crate::scrollback::Scrollback;
use crate::scrollback::row::Row;

/// Export one retained row for a background search, using the same cell rules
/// as [`search_grid`]: `WIDE_CONT` cells are skipped, `WIDE` cells advance two
/// columns, and a cell's grapheme cluster (if any) is its full text. Every
/// byte of a cell's text maps to that cell's starting column; the final entry
/// is the column after the last cell. Text is copied unchanged.
pub(crate) fn export_search_row(first_global: u64, abs: u32, row: &Row) -> SearchRow {
    let mut text = String::new();
    let mut cols: Vec<u16> = Vec::new();
    let mut end_col = 0u16;
    for col in 0..row.used {
        let cell = row.cells[col];
        if cell.attrs.contains(Attr::WIDE_CONT) {
            continue;
        }
        let start_col = col as u16;
        if let Some(cluster) = row.clusters.get(&col) {
            text.push_str(cluster);
        } else {
            text.push(cell.glyph());
        }
        cols.resize(text.len(), start_col);
        end_col = start_col
            + if cell.attrs.contains(Attr::WIDE) {
                2
            } else {
                1
            };
    }
    cols.push(end_col);
    SearchRow {
        global: first_global + u64::from(abs),
        text,
        cols,
        wrapped: row.wrapped,
    }
}

pub(crate) fn search_grid(g: &Scrollback, query: &str) -> Vec<SearchHit> {
    if query.is_empty() {
        return Vec::new();
    }
    let q = query.to_lowercase();
    let mut hits = Vec::new();
    let mut text = String::new();
    let mut positions = Vec::new();
    g.for_each_logical_row(&mut |abs, row| {
        let abs = abs as usize;
        for col in 0..row.used {
            let cell = row.cells[col];
            if cell.attrs.contains(Attr::WIDE_CONT) {
                continue;
            }
            let start = text.len();
            if let Some(cluster) = row.clusters.get(&col) {
                text.extend(cluster.chars().flat_map(char::to_lowercase));
            } else {
                text.extend(cell.glyph().to_lowercase());
            }
            let end_col = col as u16
                + if cell.attrs.contains(Attr::WIDE) {
                    2
                } else {
                    1
                };
            positions.resize(text.len(), (abs as u32, col as u16, end_col));
            debug_assert!(text.len() >= start);
        }
        if !row.wrapped {
            push_hits(&mut hits, &text, &positions, &q);
            text.clear();
            positions.clear();
        }
    });
    push_hits(&mut hits, &text, &positions, &q);
    hits
}

fn push_hits(hits: &mut Vec<SearchHit>, text: &str, positions: &[(u32, u16, u16)], q: &str) {
    for (start, matched) in text.match_indices(q) {
        let (abs_row, col, _) = positions[start];
        let (end_row, _, end_col) = positions[start + matched.len() - 1];
        hits.push(SearchHit {
            abs_row,
            col,
            end_row,
            end_col,
        });
    }
}
