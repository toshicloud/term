//! Repack soft-wrapped physical rows without changing grapheme text or hard breaks.

use std::collections::VecDeque;

use crate::{Attr, Cell, GridPosition};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::scrollback::Scrollback;
use crate::scrollback::chunk::ChunkCaps;
use crate::scrollback::history::HistoryStore;
use crate::scrollback::row::Row;

/// Byte budget for each reflow-local buffer cache (same policy as the
/// persistent scrollback pools).
const REFLOW_CACHE_BYTES: usize = 256 * 1024;
const REFLOW_SCRATCH_COUNT: usize = 256;
const REFLOW_COMPACT_COUNT: usize = 1024;

#[cfg(test)]
pub(super) static SPARE_CACHE_HW: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);
#[cfg(test)]
pub(super) static COMPACT_CACHE_HW: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);
#[cfg(test)]
pub(super) static SPARE_COUNT_HW: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);
#[cfg(test)]
pub(super) static COMPACT_COUNT_HW: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

impl Scrollback {
    pub(super) fn resize_grid(
        &mut self,
        cols: u16,
        rows: u16,
        external: &mut [Option<GridPosition>],
    ) {
        let (cols, rows) = (cols.max(1), rows.max(1));
        if (cols, rows) == (self.cols, self.rows) {
            return;
        }
        self.normalize_primary();
        let cursor = if self.in_alt {
            self.main_cursor
        } else {
            self.cursor
        };
        let pending = if self.in_alt {
            self.main_wrap_pending
        } else {
            self.wrap_pending
        };
        let old_hist = self.history.len() as u32;
        let followed_cursor = self.view_offset == self.reflow_tail.len() as u32;
        let cursor_abs = old_hist + u32::from(cursor.row);
        let mut points = vec![
            Some(GridPosition {
                row: cursor_abs,
                col: cursor.col.saturating_add(u16::from(pending)),
            }),
            Some(GridPosition {
                row: old_hist + u32::from(self.saved_primary.cursor.row),
                col: self
                    .saved_primary
                    .cursor
                    .col
                    .saturating_add(u16::from(self.saved_primary.wrap_pending)),
            }),
            Some(GridPosition {
                row: self.view_start(),
                col: 0,
            }),
        ];
        for mark in &self.prompt_marks {
            let row = cursor_abs.saturating_sub(u32::from(mark.row_from_bottom));
            points.push(Some(GridPosition {
                row,
                col: mark.start_col,
            }));
            points.push(Some(GridPosition {
                row,
                col: mark.end_col,
            }));
        }
        let block_start = points.len();
        for block in &self.blocks {
            points.push(Some(block.prompt_start));
            points.push(Some(block.prompt_end));
            points.push(Some(block.command_start));
            points.push(Some(block.command_end));
            points.push(Some(block.output_start));
            points.push(Some(block.output_end));
        }
        let open_start = points.len();
        if let Some(open) = &self.open_block {
            points.push(Some(open.prompt_start));
            points.push(Some(open.prompt_end));
            points.push(Some(open.command_start));
            points.push(open.command_end);
            points.push(open.output_start);
        }
        let image_start = points.len();
        let image_points = self.graphics.anchors();
        points.extend_from_slice(&image_points);
        let selection_start = points.len();
        if !self.in_alt {
            points.push(self.selection.map(|(a, _)| a));
            points.push(self.selection.map(|(_, b)| b));
        }
        let external_start = points.len();
        if !self.in_alt {
            points.extend_from_slice(external);
        }
        let redraw_start_idx = points.len();
        points.push(
            self.prompt_redraw_start
                .map(|row| GridPosition { row, col: 0 }),
        );

        // Unused viewport padding is not a sequence of logical blank lines.
        let required_row = points
            .iter()
            .flatten()
            .map(|p| p.row)
            .max()
            .unwrap_or(cursor_abs);
        while old_hist as usize + self.screen.len() > required_row as usize + 1
            && self.reflow_tail.is_empty()
            && self.screen.last().is_some_and(|r| {
                r.used == 0 && !r.wrapped && r.cells.iter().all(|c| *c == Cell::EMPTY)
            })
        {
            let Some(row) = self.screen.pop() else {
                break;
            };
            self.recycle(row);
        }
        // Capture the abs clear range while history still has its old length.
        // `.last` is history.len()+primary cursor.row (Screen.zig L1716-1720);
        // after replace that would be just cursor.row and wipe prior history.
        let blank_from = self.prompt_redraw_clear_start();
        let blank_last_only = self.prompt_redraw_last_only();
        // Same width: rows are already laid out, so only move rows between the
        // screen, tail and history; retained (packed/cold) history is untouched.
        let (discarded, retained_end) = if self.can_resize_rows_in_place(cols, blank_from) {
            self.resize_rows_in_place(rows, cursor_abs, blank_from, blank_last_only)
        } else {
            self.reflow_all(cols, rows, blank_from, blank_last_only, &mut points)
        };
        self.cols = cols;
        self.rows = rows;
        self.tabstops.resize(cols);
        // Drop pooled buffers wider than the new geometry so narrowed
        // instances do not retain oversize caches.
        self.compact_bufs.retain(|b| b.capacity() <= cols as usize);
        self.full_bufs
            .retain(|(b, _, _)| b.capacity() <= (cols as usize).saturating_mul(2).max(32));
        self.ring = 0;
        self.scroll_top = 0;
        self.scroll_bottom = rows - 1;
        self.scroll_left = 0;
        self.scroll_right = cols - 1;
        for point in &mut points {
            *point = point
                .filter(|p| (p.row as usize) < retained_end)
                .and_then(|p| {
                    p.row
                        .checked_sub(discarded as u32)
                        .map(|row| GridPosition { row, col: p.col })
                });
        }
        let new_hist = self.history.len() as u32;
        self.graphics
            .restore_anchors(&points[image_start..image_start + image_points.len()]);
        let position = points[0].unwrap_or_default();
        let mut new_cursor = cursor;
        new_cursor.col = position.col.min(cols - 1);
        new_cursor.row = position
            .row
            .saturating_sub(new_hist)
            .min(u32::from(rows - 1)) as u16;
        let new_pending = position.col >= cols && self.wrap;
        if self.in_alt {
            self.main_cursor = new_cursor;
            self.main_wrap_pending = new_pending;
        } else {
            self.cursor = new_cursor;
            self.wrap_pending = new_pending;
        }
        if let Some(saved) = points[1] {
            self.saved_primary.cursor.col = saved.col.min(cols - 1);
            self.saved_primary.cursor.row =
                saved.row.saturating_sub(new_hist).min(u32::from(rows - 1)) as u16;
            self.saved_primary.wrap_pending = saved.col >= cols && self.wrap;
        }
        self.view_offset = if followed_cursor {
            self.reflow_tail.len() as u32
        } else {
            points[2]
                .map(|p| (new_hist + self.reflow_tail.len() as u32).saturating_sub(p.row))
                .unwrap_or(new_hist + self.reflow_tail.len() as u32)
        };
        let marks = std::mem::take(&mut self.prompt_marks);
        for (i, mut mark) in marks.into_iter().enumerate() {
            if let (Some(start), Some(end)) = (points[3 + i * 2], points[4 + i * 2]) {
                mark.row_from_bottom = position
                    .row
                    .saturating_sub(start.row)
                    .min(u32::from(u16::MAX)) as u16;
                mark.start_col = start.col.min(cols - 1);
                mark.end_col = end.col.min(cols);
                self.prompt_marks.push(mark);
            }
        }
        let finished = std::mem::take(&mut self.blocks);
        let mut restored = Vec::with_capacity(finished.len());
        for (i, mut block) in finished.into_iter().enumerate() {
            let base = block_start + i * 6;
            let mapped = [
                points[base],
                points[base + 1],
                points[base + 2],
                points[base + 3],
                points[base + 4],
                points[base + 5],
            ];
            if let [Some(ps), Some(pe), Some(cs), Some(ce), Some(os), Some(oe)] = mapped {
                block.prompt_start = ps;
                block.prompt_end = pe;
                block.command_start = cs;
                block.command_end = ce;
                block.output_start = os;
                block.output_end = oe;
                crate::scrollback::sync_block_rows(&mut block);
                restored.push(block);
            }
        }
        self.blocks = restored;
        if let Some(mut open) = self.open_block.take() {
            let mapped = [
                points[open_start],
                points[open_start + 1],
                points[open_start + 2],
                points.get(open_start + 3).copied().flatten(),
                points.get(open_start + 4).copied().flatten(),
            ];
            if let (Some(ps), Some(pe), Some(cs)) = (mapped[0], mapped[1], mapped[2]) {
                open.prompt_start = ps;
                open.prompt_end = pe;
                open.command_start = cs;
                open.command_end = mapped[3].or(open.command_end);
                open.output_start = mapped[4].or(open.output_start);
                self.open_block = Some(open);
            }
        }
        self.prompt_redraw_start = points
            .get(redraw_start_idx)
            .copied()
            .flatten()
            .map(|p| p.row);
        if let Some(open) = &self.open_block
            && open.output_start.is_none()
        {
            self.prompt_redraw_start = Some(open.prompt_start.row);
        }
        if self.in_alt {
            if let Some((a, b)) = &mut self.selection {
                for point in [a, b] {
                    point.row = point.row.min(u32::from(rows - 1));
                    point.col = point.col.min(cols - 1);
                }
            }
            for point in external.iter_mut().flatten() {
                point.row = point.row.min(u32::from(rows - 1));
                point.col = point.col.min(cols - 1);
            }
        } else {
            self.selection = points[selection_start].zip(points[selection_start + 1]);
            external.copy_from_slice(&points[external_start..redraw_start_idx]);
        }

        // Alternate-screen applications redraw their rectangular screen; they
        // do not acquire history or normal-screen logical reflow.
        if !self.alt.is_empty() {
            for row in &mut self.alt {
                row.resize_cols(cols as usize, Cell::EMPTY);
            }
            self.alt.truncate(rows as usize);
            while self.alt.len() < rows as usize {
                let row = self.alloc_row(cols as usize, Cell::EMPTY);
                self.alt.push(row);
            }
        }
        if self.in_alt {
            self.cursor.col = self.cursor.col.min(cols - 1);
            self.cursor.row = self.cursor.row.min(rows - 1);
            self.saved_alt.cursor.col = self.saved_alt.cursor.col.min(cols - 1);
            self.saved_alt.cursor.row = self.saved_alt.cursor.row.min(rows - 1);
            if self.saved_alt.cursor.col + 1 < cols {
                self.saved_alt.wrap_pending = false;
            }
            self.wrap_pending = false;
        }
        self.dirty_tracker.resize(self.rows);
        self.mark_full_dirty();
    }

    /// Whether a resize can keep the existing row layout: same width and no
    /// history row needs the prompt-redraw wipe (retained history is never
    /// rewritten). Rows pulled back onto a taller screen come only from the
    /// history tail (`pop_tail_rows`), so older packed/cold chunks survive.
    fn can_resize_rows_in_place(&self, cols: u16, blank_from: Option<u32>) -> bool {
        let hist = self.history.len();
        cols == self.cols && blank_from.is_none_or(|start| start as usize >= hist)
    }

    /// Height-only resize: same layout as a same-width reflow without
    /// draining or repacking history. Only top screen rows move into history
    /// (shrinking above the cursor); growing pulls the newest history rows
    /// back from the store tail, then tail/padding rows join the screen.
    /// Returns `(discarded front rows, retained end)` in the
    /// pre-resize absolute row space.
    fn resize_rows_in_place(
        &mut self,
        rows: u16,
        cursor_abs: u32,
        blank_from: Option<u32>,
        blank_last_only: bool,
    ) -> (usize, usize) {
        let rows = rows as usize;
        let limit = self.scrollback_limit;
        let cols = self.cols as usize;
        let hist = self.history.len();
        let mut live: VecDeque<Row> = self
            .screen
            .drain(..)
            .chain(self.reflow_tail.drain(..))
            .collect();
        if let Some(start) = blank_from {
            for (i, row) in live.iter_mut().enumerate() {
                let abs = (hist + i) as u32;
                if (blank_last_only && abs == start) || (!blank_last_only && abs >= start) {
                    row.clear(Cell::EMPTY);
                }
            }
        }
        // Growing past the live rows: the newest history rows return to the
        // top of the screen (as a full reflow would place them). Absolute row
        // indices are unchanged; only the history/screen boundary moves.
        let short = rows.saturating_sub(live.len());
        if short > 0 {
            // History rows are compact; screen rows are full-width.
            for mut row in self.history.pop_tail_rows(short).into_iter().rev() {
                let full = self.take_full_buf(cols, Cell::EMPTY);
                row.materialize(full);
                live.push_front(row);
            }
        }
        let hist = self.history.len();
        while live.len() < rows {
            let row = self.alloc_row(cols, Cell::EMPTY);
            live.push_back(row);
        }
        let history_len = (hist + live.len() - rows)
            .min(cursor_abs as usize)
            .max(hist);
        let mut discarded = 0;
        for _ in hist..history_len {
            let Some(mut row) = live.pop_front() else {
                break;
            };
            self.compact_history_row(&mut row);
            discarded += self.history.push(row) as usize;
        }
        let mut tail = live.split_off(rows.min(live.len()));
        while tail.len() > limit {
            let Some(row) = tail.pop_back() else {
                break;
            };
            self.recycle(row);
        }
        let retained_end = history_len + rows + tail.len();
        while self.history.len() + tail.len() > limit && self.history.evict_front() {
            discarded += 1;
        }
        self.screen = live.into();
        self.reflow_tail = tail;
        (discarded, retained_end)
    }

    /// Full logical reflow. Rows stream straight into the new history store;
    /// only the active screen window (plus the retained below-cursor tail) is
    /// buffered. Returns `(discarded front rows, retained end)` in the
    /// reflowed absolute row space.
    fn reflow_all(
        &mut self,
        cols: u16,
        rows: u16,
        blank_from: Option<u32>,
        blank_last_only: bool,
        points: &mut [Option<GridPosition>],
    ) -> (usize, usize) {
        let rows = rows as usize;
        let limit = self.scrollback_limit;
        let old_cols = self.cols as usize;
        // Stream the store chunk-at-a-time; consumed bodies are released as
        // reflow advances. No full decoded input Vec and no output Vec.
        let mut store = std::mem::replace(
            &mut self.history,
            HistoryStore::new(limit, cols, ChunkCaps::default()),
        );
        let mut history = HistoryStore::new(limit, cols, ChunkCaps::default());
        let mut live: VecDeque<Row> = VecDeque::new();
        let mut committed = 0usize;
        let mut discarded = 0usize;
        {
            let old = store
                .drain_rows()
                .chain(self.screen.drain(..))
                .chain(self.reflow_tail.drain(..))
                .enumerate()
                .map(|(i, mut row)| {
                    let wipe = match blank_from {
                        Some(start) if blank_last_only => i as u32 == start,
                        Some(start) => i as u32 >= start,
                        None => false,
                    };
                    if wipe {
                        row.clear(Cell::EMPTY);
                    }
                    row
                });
            let mut emitted = 0usize;
            // A row is history once `rows` rows follow it and it is above the
            // reflowed cursor (`pivot`). Before the cursor is mapped every
            // emitted row is above it, since it maps onto a later row.
            let mut sink = |row: Row, pivot: Option<u32>| {
                let idx = emitted;
                emitted += 1;
                if pivot
                    .is_some_and(|c| idx >= (c as usize).saturating_add(rows).saturating_add(limit))
                {
                    // Beyond the retained below-cursor tail.
                    return;
                }
                live.push_back(row);
                while live.len() > rows && pivot.is_none_or(|c| committed < c as usize) {
                    let Some(row) = live.pop_front() else {
                        break;
                    };
                    discarded += history.push(row) as usize;
                    committed += 1;
                }
            };
            reflow(old, cols, old_cols, points, &mut sink);
        }
        while live.len() < rows {
            let row = self.alloc_row(cols as usize, Cell::EMPTY);
            live.push_back(row);
        }
        // Keep the logical cursor visible even when reflow expands text below it.
        // Such rows remain retained below the active viewport and can be scrolled
        // to or restored by a wider/taller resize.
        let cursor_row = points[0].map(|p| p.row as usize).unwrap_or(0);
        while live.len() > rows && committed < cursor_row {
            let Some(row) = live.pop_front() else {
                break;
            };
            discarded += history.push(row) as usize;
            committed += 1;
        }
        let mut tail = live.split_off(rows);
        tail.truncate(limit);
        let retained_end = committed + rows + tail.len();
        while history.len() + tail.len() > limit && history.evict_front() {
            discarded += 1;
        }
        // Reflow emits compact history rows directly; only the writable
        // active rows (screen and retained tail) are materialized full-width
        // and fully initialized.
        let mut screen: Vec<Row> = live.into();
        for row in screen.iter_mut() {
            let full = self.take_full_buf(cols as usize, Cell::EMPTY);
            row.materialize(full);
        }
        for row in tail.iter_mut() {
            let full = self.take_full_buf(cols as usize, Cell::EMPTY);
            row.materialize(full);
        }
        self.history = history;
        self.screen = screen;
        self.reflow_tail = tail;
        (discarded, retained_end)
    }
}

/// Reflowed row sink: receives each finished row in order with the reflowed
/// row of `anchors[0]` (the pivot), once that anchor has been mapped.
struct Emit<'a> {
    sink: &'a mut dyn FnMut(Row, Option<u32>),
    len: u32,
    pivot: Option<u32>,
}

impl Emit<'_> {
    fn push(&mut self, row: Row) {
        (self.sink)(row, self.pivot);
        self.len += 1;
    }
}

/// Repack `old` rows to `cols`, streaming each finished row to `emit` and
/// remapping `anchors` (a `None` result means the anchor's text was lost).
/// Anchors are visited through a `(row, col)`-sorted index with a monotonic
/// cursor, so each one costs O(1) amortized instead of a scan per cell.
pub(super) fn reflow(
    old: impl IntoIterator<Item = Row>,
    cols: u16,
    old_cols: usize,
    anchors: &mut [Option<GridPosition>],
    emit: &mut dyn FnMut(Row, Option<u32>),
) {
    let mut order: Vec<(GridPosition, usize)> = anchors
        .iter()
        .enumerate()
        .filter_map(|(i, p)| p.map(|p| (p, i)))
        .collect();
    order.sort_unstable_by_key(|&(p, i)| (p.row, p.col, i));
    anchors.fill(None);
    let cols = cols as usize;
    let mut out = Emit {
        sink: emit,
        len: 0,
        pivot: None,
    };
    // Full-width scratch buffers from consumed full rows / finished rows and
    // compact buffers from consumed history rows. Both are byte-budgeted
    // locals; the active scratch is separate and tracked outside the caches.
    let mut spare: VecDeque<Vec<Cell>> = VecDeque::new();
    let mut spare_bytes: usize = 0;
    let mut compact_spare: VecDeque<Vec<Cell>> = VecDeque::new();
    let mut compact_bytes: usize = 0;
    let mut current = Row::scratch(vec![Cell::EMPTY; cols]);
    let mut open = false;
    let mut next = 0usize;
    for (r, mut row) in old.into_iter().enumerate() {
        let r = r as u32;
        // Anchors on rows that were never yielded stay lost.
        while next < order.len() && order[next].0.row < r {
            next += 1;
        }
        let mut end = next;
        while end < order.len() && order[end].0.row == r {
            end += 1;
        }
        let pad = row.padding_cell();
        // Logical extent: anchored columns and used content, capped by the
        // old logical width. Physical storage may be shorter for trimmed
        // rows; padding cells are read virtually below.
        let anchored = if end > next {
            order[end - 1].0.col as usize
        } else {
            0
        };
        let extent = anchored.max(row.used).min(old_cols);
        let mut col = 0;
        while col < extent {
            let mut cell = row
                .cells
                .get(col)
                .copied()
                .unwrap_or_else(|| row.padding_cell());
            if cell.attrs.contains(Attr::WIDE_CONT) {
                // A continuation without its wide head: anchors on it keep
                // the current logical position instead of being dropped.
                while next < end && order[next].0.col as usize <= col {
                    anchors[order[next].1] = Some(GridPosition {
                        row: out.len,
                        col: current.used as u16,
                    });
                    next += 1;
                }
                col += 1;
                continue;
            }
            let old_width = if cell.attrs.contains(Attr::WIDE) {
                2
            } else {
                1
            };
            let text = row.clusters.remove(&col);
            let link = row.links.remove(&col);
            let underline = row.underline.remove(&col);
            if old_width == 2 {
                row.underline.remove(&(col + 1));
            }
            let width = text
                .as_deref()
                .map(cluster_width)
                .unwrap_or_else(|| char_width(cell.glyph()))
                .clamp(1, 2)
                .min(cols);
            if current.used + width > cols {
                // Flush through the same compact conversion as row ends so a
                // stale scratch suffix can never be published. A soft wrap
                // publishes the default blank, matching the original
                // Row::new(Cell::EMPTY) assembly rows.
                current.wrapped = true;
                out.pivot = pivot_row(anchors);
                flush_row(
                    &mut current,
                    &mut out,
                    &mut spare,
                    &mut spare_bytes,
                    &mut compact_spare,
                    &mut compact_bytes,
                    Cell::EMPTY,
                    cols,
                );
            }
            let target = current.used;
            // Anchors inside this cell; ones at or past `extent` are mapped
            // to the row end below.
            let hit_end = (col + old_width).min(extent);
            while next < end && (order[next].0.col as usize) < hit_end {
                let (p, i) = order[next];
                anchors[i] = Some(GridPosition {
                    row: out.len,
                    col: (target + (p.col as usize).saturating_sub(col).min(width - 1)) as u16,
                });
                next += 1;
            }
            cell.attrs.remove(Attr::WIDE | Attr::WIDE_CONT);
            if width == 2 {
                cell.attrs.insert(Attr::WIDE);
            }
            current.cells[target] = cell;
            if width == 2 {
                current.cells[target + 1] = Cell {
                    ch: 0,
                    fg: cell.fg,
                    bg: cell.bg,
                    attrs: Attr((cell.attrs.0 & !Attr::WIDE) | Attr::WIDE_CONT),
                };
            }
            if let Some(text) = text {
                current.clusters.insert(target, text);
            }
            if let Some(link) = link {
                for c in target..target + width {
                    current.links.insert(c, link.clone());
                }
            }
            if let Some(color) = underline {
                for c in target..target + width {
                    current.underline.insert(c, color);
                }
            }
            current.used += width;
            col += old_width;
        }
        while next < end {
            anchors[order[next].1] = Some(GridPosition {
                row: out.len,
                col: current.used as u16,
            });
            next += 1;
        }
        open = row.wrapped;
        if !open {
            // Hard row end: the source row's padding is preserved.
            out.pivot = pivot_row(anchors);
            flush_row(
                &mut current,
                &mut out,
                &mut spare,
                &mut spare_bytes,
                &mut compact_spare,
                &mut compact_bytes,
                pad,
                cols,
            );
        }
        let b = row.cells;
        if b.len() < old_cols {
            recycle_compact(&mut compact_spare, &mut compact_bytes, b);
        } else if b.len() == old_cols {
            recycle_scratch(&mut spare, &mut spare_bytes, b);
        }
    }
    if open {
        // Trailing open row: the original leaves it assembled from EMPTY
        // rows, so the implicit tail is the default blank.
        out.pivot = pivot_row(anchors);
        flush_row(
            &mut current,
            &mut out,
            &mut spare,
            &mut spare_bytes,
            &mut compact_spare,
            &mut compact_bytes,
            Cell::EMPTY,
            cols,
        );
    }
}

/// Reflowed row of the pivot anchor (`anchors[0]`), once mapped.
fn pivot_row(anchors: &[Option<GridPosition>]) -> Option<u32> {
    anchors.first().copied().flatten().map(|p| p.row)
}

/// Kitty graphics Unicode placeholder: always a single cell.
const KITTY_PLACEHOLDER: char = '\u{10EEEE}';

/// Inclusive code point ranges of the bases that have an emoji (VS16) and a
/// text (VS15) presentation in `emoji-variation-sequences.txt` (Unicode
/// 2026-01-09); sorted and non-overlapping. The ASCII keycap bases
/// (`#`, `*`, `0`-`9`) are left out: they stay narrow.
const EMOJI_VS_BASES: &[(u32, u32)] = &[
    (0xA9, 0xA9),
    (0xAE, 0xAE),
    (0x203C, 0x203C),
    (0x2049, 0x2049),
    (0x2122, 0x2122),
    (0x2139, 0x2139),
    (0x2194, 0x2199),
    (0x21A9, 0x21AA),
    (0x231A, 0x231B),
    (0x2328, 0x2328),
    (0x23CF, 0x23CF),
    (0x23E9, 0x23F3),
    (0x23F8, 0x23FA),
    (0x24C2, 0x24C2),
    (0x25AA, 0x25AB),
    (0x25B6, 0x25B6),
    (0x25C0, 0x25C0),
    (0x25FB, 0x25FE),
    (0x2600, 0x2604),
    (0x260E, 0x260E),
    (0x2611, 0x2611),
    (0x2614, 0x2615),
    (0x2618, 0x2618),
    (0x261D, 0x261D),
    (0x2620, 0x2620),
    (0x2622, 0x2623),
    (0x2626, 0x2626),
    (0x262A, 0x262A),
    (0x262E, 0x262F),
    (0x2638, 0x263A),
    (0x2640, 0x2640),
    (0x2642, 0x2642),
    (0x2648, 0x2653),
    (0x265F, 0x2660),
    (0x2663, 0x2663),
    (0x2665, 0x2666),
    (0x2668, 0x2668),
    (0x267B, 0x267B),
    (0x267E, 0x267F),
    (0x2692, 0x2697),
    (0x2699, 0x2699),
    (0x269B, 0x269C),
    (0x26A0, 0x26A1),
    (0x26A7, 0x26A7),
    (0x26AA, 0x26AB),
    (0x26B0, 0x26B1),
    (0x26BD, 0x26BE),
    (0x26C4, 0x26C5),
    (0x26C8, 0x26C8),
    (0x26CE, 0x26CF),
    (0x26D1, 0x26D1),
    (0x26D3, 0x26D4),
    (0x26E9, 0x26EA),
    (0x26F0, 0x26F5),
    (0x26F7, 0x26FA),
    (0x26FD, 0x26FD),
    (0x2702, 0x2702),
    (0x2705, 0x2705),
    (0x2708, 0x270D),
    (0x270F, 0x270F),
    (0x2712, 0x2712),
    (0x2714, 0x2714),
    (0x2716, 0x2716),
    (0x271D, 0x271D),
    (0x2721, 0x2721),
    (0x2728, 0x2728),
    (0x2733, 0x2734),
    (0x2744, 0x2744),
    (0x2747, 0x2747),
    (0x274C, 0x274C),
    (0x274E, 0x274E),
    (0x2753, 0x2755),
    (0x2757, 0x2757),
    (0x2763, 0x2764),
    (0x2795, 0x2797),
    (0x27A1, 0x27A1),
    (0x27B0, 0x27B0),
    (0x27BF, 0x27BF),
    (0x2934, 0x2935),
    (0x2B05, 0x2B07),
    (0x2B1B, 0x2B1C),
    (0x2B50, 0x2B50),
    (0x2B55, 0x2B55),
    (0x3030, 0x3030),
    (0x303D, 0x303D),
    (0x3297, 0x3297),
    (0x3299, 0x3299),
    (0x1F004, 0x1F004),
    (0x1F170, 0x1F171),
    (0x1F17E, 0x1F17F),
    (0x1F202, 0x1F202),
    (0x1F21A, 0x1F21A),
    (0x1F22F, 0x1F22F),
    (0x1F237, 0x1F237),
    (0x1F30D, 0x1F30F),
    (0x1F315, 0x1F315),
    (0x1F31C, 0x1F31C),
    (0x1F321, 0x1F321),
    (0x1F324, 0x1F32C),
    (0x1F336, 0x1F336),
    (0x1F378, 0x1F378),
    (0x1F37D, 0x1F37D),
    (0x1F393, 0x1F393),
    (0x1F396, 0x1F397),
    (0x1F399, 0x1F39B),
    (0x1F39E, 0x1F39F),
    (0x1F3A7, 0x1F3A7),
    (0x1F3AC, 0x1F3AE),
    (0x1F3C2, 0x1F3C2),
    (0x1F3C4, 0x1F3C4),
    (0x1F3C6, 0x1F3C6),
    (0x1F3CA, 0x1F3CE),
    (0x1F3D4, 0x1F3E0),
    (0x1F3ED, 0x1F3ED),
    (0x1F3F3, 0x1F3F3),
    (0x1F3F5, 0x1F3F5),
    (0x1F3F7, 0x1F3F7),
    (0x1F408, 0x1F408),
    (0x1F415, 0x1F415),
    (0x1F41F, 0x1F41F),
    (0x1F426, 0x1F426),
    (0x1F43F, 0x1F43F),
    (0x1F441, 0x1F442),
    (0x1F446, 0x1F449),
    (0x1F44D, 0x1F44E),
    (0x1F453, 0x1F453),
    (0x1F46A, 0x1F46A),
    (0x1F47D, 0x1F47D),
    (0x1F4A3, 0x1F4A3),
    (0x1F4B0, 0x1F4B0),
    (0x1F4B3, 0x1F4B3),
    (0x1F4BB, 0x1F4BB),
    (0x1F4BF, 0x1F4BF),
    (0x1F4CB, 0x1F4CB),
    (0x1F4DA, 0x1F4DA),
    (0x1F4DF, 0x1F4DF),
    (0x1F4E4, 0x1F4E6),
    (0x1F4EA, 0x1F4ED),
    (0x1F4F7, 0x1F4F7),
    (0x1F4F9, 0x1F4FB),
    (0x1F4FD, 0x1F4FD),
    (0x1F508, 0x1F508),
    (0x1F50D, 0x1F50D),
    (0x1F512, 0x1F513),
    (0x1F549, 0x1F54A),
    (0x1F550, 0x1F567),
    (0x1F56F, 0x1F570),
    (0x1F573, 0x1F579),
    (0x1F587, 0x1F587),
    (0x1F58A, 0x1F58D),
    (0x1F590, 0x1F590),
    (0x1F5A5, 0x1F5A5),
    (0x1F5A8, 0x1F5A8),
    (0x1F5B1, 0x1F5B2),
    (0x1F5BC, 0x1F5BC),
    (0x1F5C2, 0x1F5C4),
    (0x1F5D1, 0x1F5D3),
    (0x1F5DC, 0x1F5DE),
    (0x1F5E1, 0x1F5E1),
    (0x1F5E3, 0x1F5E3),
    (0x1F5E8, 0x1F5E8),
    (0x1F5EF, 0x1F5EF),
    (0x1F5F3, 0x1F5F3),
    (0x1F5FA, 0x1F5FA),
    (0x1F610, 0x1F610),
    (0x1F687, 0x1F687),
    (0x1F68D, 0x1F68D),
    (0x1F691, 0x1F691),
    (0x1F694, 0x1F694),
    (0x1F698, 0x1F698),
    (0x1F6AD, 0x1F6AD),
    (0x1F6B2, 0x1F6B2),
    (0x1F6B9, 0x1F6BA),
    (0x1F6BC, 0x1F6BC),
    (0x1F6CB, 0x1F6CB),
    (0x1F6CD, 0x1F6CF),
    (0x1F6E0, 0x1F6E5),
    (0x1F6E9, 0x1F6E9),
    (0x1F6F0, 0x1F6F0),
    (0x1F6F3, 0x1F6F3),
];

/// Whether `c` is a standardized emoji variation sequence base.
fn is_emoji_vs_base(c: char) -> bool {
    let c = u32::from(c);
    EMOJI_VS_BASES
        .binary_search_by(|&(lo, hi)| {
            if c < lo {
                std::cmp::Ordering::Greater
            } else if c > hi {
                std::cmp::Ordering::Less
            } else {
                std::cmp::Ordering::Equal
            }
        })
        .is_ok()
}

/// Display width (1 or 2) of a grapheme cluster, matching the grid's
/// `grid_ops::width::cluster_width`: a variation selector directly after an
/// emoji-capable base picks the presentation (VS16 wide, VS15 narrow). The
/// Kitty placeholder (with its row/column diacritics) is one cell.
fn cluster_width(text: &str) -> usize {
    let mut chars = text.chars();
    let Some(base) = chars.next() else {
        return 1;
    };
    if base == KITTY_PLACEHOLDER {
        return 1;
    }
    if is_emoji_vs_base(base) {
        match chars.next() {
            Some('\u{FE0F}') => return 2,
            Some('\u{FE0E}') => return 1,
            _ => {}
        }
    }
    UnicodeWidthStr::width(text).clamp(1, 2)
}

/// Display width of a lone scalar (the Kitty placeholder is one cell).
fn char_width(c: char) -> usize {
    if c == KITTY_PLACEHOLDER {
        1
    } else {
        UnicodeWidthChar::width(c).unwrap_or(1)
    }
}

fn buffer_bytes(b: &Vec<Cell>) -> usize {
    b.capacity() * size_of::<Cell>()
}

/// Publish the current row compactly, recycle its scratch, and start the next
/// row on a recycled scratch. Always converts, so padding is never stale.
#[allow(
    clippy::too_many_arguments,
    reason = "a row flush needs the row, output, all four scratch buffers with their byte counters, the padding cell and the width"
)]
fn flush_row(
    current: &mut Row,
    out: &mut Emit<'_>,
    spare: &mut VecDeque<Vec<Cell>>,
    spare_bytes: &mut usize,
    compact_spare: &mut VecDeque<Vec<Cell>>,
    compact_bytes: &mut usize,
    pad: Cell,
    cols: usize,
) {
    let used = current.used.min(cols);
    let compact = take_compact_local(compact_spare, compact_bytes, used);
    let scratch = current.swap_to_compact(compact, pad);
    let next = Row::scratch(take_scratch(spare, spare_bytes, cols));
    let finished = std::mem::replace(current, next);
    out.push(finished);
    recycle_scratch(spare, spare_bytes, scratch);
}
fn take_scratch(
    spare: &mut VecDeque<Vec<Cell>>,
    spare_bytes: &mut usize,
    cols: usize,
) -> Vec<Cell> {
    if let Some(mut b) = spare.pop_back() {
        *spare_bytes -= buffer_bytes(&b);
        if b.len() != cols {
            b.clear();
            b.resize(cols, Cell::EMPTY);
        }
        return b;
    }
    vec![Cell::EMPTY; cols]
}

/// Cache a full-width scratch within the byte budget, evicting the oldest
/// entries first so recent reuse is preserved.
fn recycle_scratch(spare: &mut VecDeque<Vec<Cell>>, spare_bytes: &mut usize, buf: Vec<Cell>) {
    let bytes = buffer_bytes(&buf);
    if bytes == 0 || bytes > REFLOW_CACHE_BYTES {
        return;
    }
    while !spare.is_empty()
        && (*spare_bytes + bytes > REFLOW_CACHE_BYTES || spare.len() >= REFLOW_SCRATCH_COUNT)
    {
        let Some(old) = spare.pop_front() else {
            break;
        };
        *spare_bytes -= buffer_bytes(&old);
    }
    if *spare_bytes + bytes <= REFLOW_CACHE_BYTES && spare.len() < REFLOW_SCRATCH_COUNT {
        *spare_bytes += bytes;
        spare.push_back(buf);
        #[cfg(test)]
        {
            SPARE_CACHE_HW.fetch_max(*spare_bytes, std::sync::atomic::Ordering::Relaxed);
            SPARE_COUNT_HW.fetch_max(spare.len(), std::sync::atomic::Ordering::Relaxed);
        }
    }
}

/// Cache a compact buffer within the byte budget, evicting oldest first.
fn recycle_compact(
    compact_spare: &mut VecDeque<Vec<Cell>>,
    compact_bytes: &mut usize,
    buf: Vec<Cell>,
) {
    let bytes = buffer_bytes(&buf);
    if bytes == 0 || bytes > REFLOW_CACHE_BYTES {
        return;
    }
    while !compact_spare.is_empty()
        && (*compact_bytes + bytes > REFLOW_CACHE_BYTES
            || compact_spare.len() >= REFLOW_COMPACT_COUNT)
    {
        let Some(old) = compact_spare.pop_front() else {
            break;
        };
        *compact_bytes -= buffer_bytes(&old);
    }
    if *compact_bytes + bytes <= REFLOW_CACHE_BYTES && compact_spare.len() < REFLOW_COMPACT_COUNT {
        *compact_bytes += bytes;
        compact_spare.push_back(buf);
        #[cfg(test)]
        {
            COMPACT_CACHE_HW.fetch_max(*compact_bytes, std::sync::atomic::Ordering::Relaxed);
            COMPACT_COUNT_HW.fetch_max(compact_spare.len(), std::sync::atomic::Ordering::Relaxed);
        }
    }
}

/// Compact buffer from a reflow-local pool: bounded scan of the most recent
/// entries for a fit (capacity within `keep ..= keep + 16`), else an exact
/// fresh allocation. The bound keeps this O(1) for large pools.
fn take_compact_local(pool: &mut VecDeque<Vec<Cell>>, bytes: &mut usize, keep: usize) -> Vec<Cell> {
    // Fast path: the most recent buffer is the common fit.
    if let Some(b) = pool.pop_back_if(|b| (keep..=keep + 16).contains(&b.capacity())) {
        *bytes -= buffer_bytes(&b);
        return b;
    }
    // Bounded scan of the most recent entries, O(1) even for full caches.
    let scan = pool.len().min(64);
    let start = pool.len() - scan;
    let mut found: Option<usize> = None;
    for i in (start..pool.len()).rev() {
        let cap = pool[i].capacity();
        if cap >= keep && cap <= keep + 16 {
            found = Some(i);
            break;
        }
    }
    match found.and_then(|i| pool.remove(i)) {
        Some(b) => {
            *bytes -= buffer_bytes(&b);
            b
        }
        None => Vec::with_capacity(keep),
    }
}
