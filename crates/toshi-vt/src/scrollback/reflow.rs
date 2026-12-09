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
        // Stream the store chunk-at-a-time; consumed bodies are released as
        // reflow advances. No full decoded input Vec and no second collect.
        let mut store = std::mem::replace(
            &mut self.history,
            HistoryStore::new(self.scrollback_limit, cols, ChunkCaps::default()),
        );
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
        let mut packed = reflow(old, cols, self.cols as usize, &mut points);
        while packed.len() < rows as usize {
            packed.push(self.alloc_row(cols as usize, Cell::EMPTY));
        }
        // Keep the logical cursor visible even when reflow expands text below it.
        // Such rows remain retained below the active viewport and can be scrolled
        // to or restored by a wider/taller resize.
        let cursor_row = points[0].map(|p| p.row as usize).unwrap_or(0);
        let history_len = (packed.len() - rows as usize).min(cursor_row);
        let mut tail = packed.split_off(history_len + rows as usize);
        tail.truncate(self.scrollback_limit);
        let retained_end = history_len + rows as usize + tail.len();
        let discarded =
            history_len.saturating_sub(self.scrollback_limit.saturating_sub(tail.len()));
        let mut screen = packed.split_off(history_len);
        // Reflow emits compact history rows directly; only the writable
        // active rows (screen and retained tail) are materialized full-width
        // and fully initialized.
        let mut tail: VecDeque<Row> = tail.into();
        for row in screen.iter_mut() {
            let full = self.take_full_buf(cols as usize, Cell::EMPTY);
            row.materialize(full);
        }
        for row in tail.iter_mut() {
            let full = self.take_full_buf(cols as usize, Cell::EMPTY);
            row.materialize(full);
        }
        let mut store = HistoryStore::new(self.scrollback_limit, cols, ChunkCaps::default());
        for row in packed.into_iter().skip(discarded) {
            store.push(row);
        }
        self.history = store;
        self.screen = screen;
        self.reflow_tail = tail;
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
}

pub(super) fn reflow(
    old: impl IntoIterator<Item = Row>,
    cols: u16,
    old_cols: usize,
    anchors: &mut [Option<GridPosition>],
) -> Vec<Row> {
    let wanted = anchors.to_vec();
    anchors.fill(None);
    let cols = cols as usize;
    let mut out = Vec::new();
    // Full-width scratch buffers from consumed full rows / finished rows and
    // compact buffers from consumed history rows. Both are byte-budgeted
    // locals; the active scratch is separate and tracked outside the caches.
    let mut spare: VecDeque<Vec<Cell>> = VecDeque::new();
    let mut spare_bytes: usize = 0;
    let mut compact_spare: VecDeque<Vec<Cell>> = VecDeque::new();
    let mut compact_bytes: usize = 0;
    let mut current = Row::scratch(vec![Cell::EMPTY; cols]);
    let mut open = false;
    for (r, mut row) in old.into_iter().enumerate() {
        let pad = row.padding_cell();
        // Logical extent: anchored columns and used content, capped by the
        // old logical width. Physical storage may be shorter for trimmed
        // rows; padding cells are read virtually below.
        let extent = wanted
            .iter()
            .flatten()
            .filter(|p| p.row == r as u32)
            .map(|p| p.col as usize)
            .max()
            .unwrap_or(0)
            .max(row.used)
            .min(old_cols);
        let mut col = 0;
        while col < extent {
            let mut cell = row
                .cells
                .get(col)
                .copied()
                .unwrap_or_else(|| row.padding_cell());
            if cell.attrs.contains(Attr::WIDE_CONT) {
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
                .map(UnicodeWidthStr::width)
                .unwrap_or_else(|| UnicodeWidthChar::width(cell.glyph()).unwrap_or(1))
                .clamp(1, 2)
                .min(cols);
            if current.used + width > cols {
                // Flush through the same compact conversion as row ends so a
                // stale scratch suffix can never be published. A soft wrap
                // publishes the default blank, matching the original
                // Row::new(Cell::EMPTY) assembly rows.
                current.wrapped = true;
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
            for (i, anchor) in wanted.iter().enumerate() {
                if let Some(p) = anchor.filter(|p| {
                    p.row == r as u32 && (col..col + old_width).contains(&(p.col as usize))
                }) {
                    anchors[i] = Some(GridPosition {
                        row: out.len() as u32,
                        col: (target + (p.col as usize - col).min(width - 1)) as u16,
                    });
                }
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
        for (i, anchor) in wanted.iter().enumerate() {
            if anchor.is_some_and(|p| p.row == r as u32 && p.col as usize >= extent) {
                anchors[i] = Some(GridPosition {
                    row: out.len() as u32,
                    col: current.used as u16,
                });
            }
        }
        open = row.wrapped;
        if !open {
            // Hard row end: the source row's padding is preserved.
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
    out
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
    out: &mut Vec<Row>,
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
