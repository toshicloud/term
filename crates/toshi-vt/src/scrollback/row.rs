use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::Arc;

use crate::{Attr, Cell, Rgb};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

pub(super) struct Row {
    pub cells: Vec<Cell>,
    pub clusters: BTreeMap<usize, Arc<str>>,
    pub links: BTreeMap<usize, Arc<str>>,
    pub underline: BTreeMap<usize, Rgb>,
    /// Content extent, excluding unused padding (including wide-wrap padding).
    pub used: usize,
    pub wrapped: bool,
    /// When known, cells beyond `used` still equal this initialization color.
    blank: Option<Cell>,
}

impl Row {
    pub(crate) fn new(cols: usize, bg: Cell) -> Self {
        Self {
            cells: vec![bg; cols],
            clusters: BTreeMap::new(),
            links: BTreeMap::new(),
            underline: BTreeMap::new(),
            used: 0,
            wrapped: false,
            blank: Some(bg),
        }
    }

    #[inline]
    pub(crate) fn clear(&mut self, bg: Cell) {
        if self.blank == Some(bg) {
            let upto = self.used.min(self.cells.len());
            self.cells[..upto].fill(bg);
        } else {
            self.cells.fill(bg);
        }
        if !self.clusters.is_empty() {
            self.clusters.clear();
        }
        if !self.links.is_empty() {
            self.links.clear();
        }
        if !self.underline.is_empty() {
            self.underline.clear();
        }
        self.used = 0;
        self.wrapped = false;
        self.blank = Some(bg);
    }

    pub(crate) fn resize_cols(&mut self, cols: usize, bg: Cell) {
        if cols == self.cells.len() {
            return;
        }
        if cols > self.cells.len() && self.blank != Some(bg) {
            self.blank = None;
        }
        self.cells.resize(cols, bg);
        self.used = self.used.min(cols);
        self.clusters.retain(|col, _| *col < cols);
        self.links.retain(|col, _| *col < cols);
        self.underline.retain(|col, _| *col < cols);
        self.repair_wide(bg);
    }

    pub(crate) fn invalidate_padding_color(&mut self, blank: Cell) {
        if self.blank != Some(blank) {
            self.blank = None;
        }
    }

    pub(crate) fn padding_cell(&self) -> Cell {
        let cell = self
            .cells
            .get(self.used)
            .copied()
            .or(self.blank)
            .unwrap_or(Cell::EMPTY);
        Cell::blank(cell.fg, cell.bg)
    }

    /// The row's known background blank for cells beyond `used`, if any.
    pub(crate) fn blank_cell(&self) -> Option<Cell> {
        self.blank
    }

    /// A scratch row used by reflow to assemble a full row before it is
    /// stored compactly. The buffer may hold stale cells; reflow only writes
    /// the prefix it uses.
    pub(super) fn scratch(cells: Vec<Cell>) -> Self {
        Self {
            cells,
            clusters: BTreeMap::new(),
            links: BTreeMap::new(),
            underline: BTreeMap::new(),
            used: 0,
            wrapped: false,
            blank: Some(Cell::EMPTY),
        }
    }

    /// Replace the assembled buffer with a compact prefix buffer and mark
    /// the implicit tail as `pad`. Returns the old (scratch) buffer so the
    /// caller can reuse it for the next row.
    pub(super) fn swap_to_compact(&mut self, mut compact: Vec<Cell>, pad: Cell) -> Vec<Cell> {
        let used = self.used.min(self.cells.len());
        compact.clear();
        compact.extend_from_slice(&self.cells[..used]);
        self.used = used;
        self.blank = Some(pad);
        std::mem::replace(&mut self.cells, compact)
    }

    /// Materialize a compact row into a full-width, fully initialized
    /// buffer: prefix copied, tail filled with the row's padding cell.
    pub(crate) fn materialize(&mut self, mut full: Vec<Cell>) {
        let used = self.used.min(self.cells.len());
        let pad = self.padding_cell();
        full[..used].copy_from_slice(&self.cells[..used]);
        full[used..].fill(pad);
        self.cells = full;
        self.blank = Some(pad);
    }

    /// Reset a row whose cell buffer was just replaced with a fully
    /// background-initialized buffer of the full width. Skips the cell fill
    /// that `clear` would repeat, while still resetting metadata and sidecars.
    pub(crate) fn reset_reused(&mut self, bg: Cell) {
        debug_assert!(self.cells.iter().all(|c| *c == bg));
        if !self.clusters.is_empty() {
            self.clusters.clear();
        }
        if !self.links.is_empty() {
            self.links.clear();
        }
        if !self.underline.is_empty() {
            self.underline.clear();
        }
        self.used = 0;
        self.wrapped = false;
        self.blank = Some(bg);
    }

    /// Drop provably redundant trailing cells from a cold (history) row.
    ///
    /// Only trims when every cell beyond `used` is exactly the row's
    /// background blank and there is no grapheme or hyperlink data past
    /// `used`. Returns the number of cell-storage bytes removed, or 0 when
    /// the row cannot be proven redundant.
    pub(crate) fn compact_redundant_tail(&mut self) -> usize {
        let Some(keep) = self.redundant_prefix_len() else {
            return 0;
        };
        let removed = (self.cells.len() - keep) * size_of::<Cell>();
        let mut trimmed = Vec::with_capacity(keep);
        trimmed.extend_from_slice(&self.cells[..keep]);
        self.cells = trimmed;
        removed
    }

    /// Length of the retained prefix when the trailing cells are provably
    /// redundant (background-blank only, no graphemes or hyperlinks past
    /// it). `None` when the row cannot be proven redundant.
    pub(crate) fn redundant_prefix_len(&self) -> Option<usize> {
        let blank = self.blank?;
        let keep = self.used.min(self.cells.len());
        if keep >= self.cells.len() {
            return None;
        }
        if !self.cells[keep..].iter().all(|c| *c == blank) {
            return None;
        }
        if self.clusters.range(keep..).next().is_some()
            || self.links.range(keep..).next().is_some()
            || self.underline.range(keep..).next().is_some()
        {
            return None;
        }
        Some(keep)
    }

    /// Clear half-wide cells intersecting an overwrite, and sparse text in it.
    /// Interior cells are immediately replaced by the caller's fast ASCII loop.
    #[inline]
    pub(crate) fn prepare_overwrite(&mut self, range: Range<usize>, blank: Cell) {
        let start = range.start.min(self.cells.len());
        let end = range.end.min(self.cells.len());
        if start >= end {
            return;
        }
        if self.clusters.is_empty()
            && self.links.is_empty()
            && self.underline.is_empty()
            && !self.cells[start].attrs.contains(Attr::WIDE_CONT)
            && !self.cells[end - 1].attrs.contains(Attr::WIDE)
        {
            return;
        }
        self.prepare_complex_overwrite(start, end, blank);
    }

    #[cold]
    fn prepare_complex_overwrite(&mut self, start: usize, end: usize, blank: Cell) {
        if start > 0 && self.cells[start].attrs.contains(Attr::WIDE_CONT) {
            self.cells[start - 1] = blank;
            self.clusters.remove(&(start - 1));
            self.links.remove(&(start - 1));
            self.underline.remove(&(start - 1));
        }
        if end < self.cells.len() && self.cells[end - 1].attrs.contains(Attr::WIDE) {
            self.cells[end] = blank;
            self.clusters.remove(&end);
            self.links.remove(&end);
            self.underline.remove(&end);
        }
        if !self.clusters.is_empty() {
            self.clusters.retain(|col, _| *col < start || *col >= end);
        }
        if !self.links.is_empty() {
            self.links.retain(|col, _| *col < start || *col >= end);
        }
        if !self.underline.is_empty() {
            self.underline.retain(|col, _| *col < start || *col >= end);
        }
    }

    pub(crate) fn erase(&mut self, range: Range<usize>, blank: Cell) {
        let start = range.start.min(self.cells.len());
        let end = range.end.min(self.cells.len());
        self.prepare_overwrite(start..end, blank);
        if self.blank != Some(blank) {
            self.blank = None;
        }
        self.cells[start..end].fill(blank);
        if end >= self.used {
            self.used = self.used.min(start);
        }
        if end == self.cells.len() {
            self.wrapped = false;
        }
    }

    /// DECSED/DECSEL: erase unprotected cells in `[start, end)` only.
    /// Never clears a `PROTECTED` cell or the other half of a protected wide pair.
    pub(crate) fn erase_unprotected(&mut self, range: Range<usize>, blank: Cell) {
        let start = range.start.min(self.cells.len());
        let end = range.end.min(self.cells.len());
        if start >= end {
            return;
        }
        let mut x0 = start;
        while x0 < end {
            while x0 < end && self.cells[x0].attrs.contains(Attr::PROTECTED) {
                x0 += 1;
            }
            if x0 >= end {
                break;
            }
            let mut x1 = x0 + 1;
            while x1 < end && !self.cells[x1].attrs.contains(Attr::PROTECTED) {
                x1 += 1;
            }
            self.erase_unprotected_run(x0, x1, blank);
            x0 = x1;
        }
    }

    /// Clear one unprotected run without spilling into neighboring protected cells.
    fn erase_unprotected_run(&mut self, mut start: usize, mut end: usize, blank: Cell) {
        let len = self.cells.len();
        start = start.min(len);
        end = end.min(len);
        if start >= end {
            return;
        }
        // Skip a continuation whose head is protected (do not damage that half).
        if self.cells[start].attrs.contains(Attr::WIDE_CONT)
            && start > 0
            && self.cells[start - 1].attrs.contains(Attr::PROTECTED)
        {
            start += 1;
            if start >= end {
                return;
            }
        }
        // Unprotected head outside the run for a CONT at start: clear the orphan head.
        if self.cells[start].attrs.contains(Attr::WIDE_CONT) && start > 0 {
            let head = start - 1;
            if !self.cells[head].attrs.contains(Attr::PROTECTED) {
                self.cells[head] = blank;
                self.clusters.remove(&head);
                self.links.remove(&head);
                self.underline.remove(&head);
            }
        }
        // Wide head at end-1: clear unprotected CONT outside, or drop head if CONT protected.
        if end > start && self.cells[end - 1].attrs.contains(Attr::WIDE) {
            if end < len && self.cells[end].attrs.contains(Attr::PROTECTED) {
                end -= 1;
            } else if end < len && !self.cells[end].attrs.contains(Attr::PROTECTED) {
                self.cells[end] = blank;
                self.clusters.remove(&end);
                self.links.remove(&end);
                self.underline.remove(&end);
            }
        }
        if start >= end {
            return;
        }
        if self.blank != Some(blank) {
            self.blank = None;
        }
        for i in start..end {
            self.cells[i] = blank;
            self.clusters.remove(&i);
            self.links.remove(&i);
            self.underline.remove(&i);
        }
        if end >= self.used {
            self.used = self.used.min(start);
        }
        if end == len {
            self.wrapped = false;
        }
    }

    /// Full-row selective clear (DECSED complete on one row).
    pub(crate) fn clear_unprotected(&mut self, blank: Cell) {
        self.erase_unprotected(0..self.cells.len(), blank);
    }

    pub(crate) fn repair_wide(&mut self, blank: Cell) {
        for i in 0..self.cells.len() {
            let attrs = self.cells[i].attrs;
            let invalid = (attrs.contains(Attr::WIDE)
                && !self
                    .cells
                    .get(i + 1)
                    .is_some_and(|c| c.attrs.contains(Attr::WIDE_CONT)))
                || (attrs.contains(Attr::WIDE_CONT)
                    && (i == 0 || !self.cells[i - 1].attrs.contains(Attr::WIDE)));
            if invalid {
                self.cells[i] = blank;
                self.clusters.remove(&i);
                self.links.remove(&i);
                self.underline.remove(&i);
            }
        }
    }

    /// Copy cells/clusters/links in `[start, end)` from `src` (same geometry).
    pub(crate) fn copy_col_range_from(&mut self, src: &Self, start: usize, end: usize) {
        let len = self.cells.len().min(src.cells.len());
        let start = start.min(len);
        let end = end.min(len);
        if start >= end {
            return;
        }
        self.blank = None;
        self.cells[start..end].copy_from_slice(&src.cells[start..end]);
        self.clusters.retain(|c, _| *c < start || *c >= end);
        self.links.retain(|c, _| *c < start || *c >= end);
        self.underline.retain(|c, _| *c < start || *c >= end);
        for (&c, text) in src.clusters.range(start..end) {
            self.clusters.insert(c, text.clone());
        }
        for (&c, link) in src.links.range(start..end) {
            self.links.insert(c, link.clone());
        }
        for (&c, color) in src.underline.range(start..end) {
            self.underline.insert(c, *color);
        }
        if end > self.used {
            self.used = self.used.max(end);
        }
    }

    /// Clear `[start, end)` without touching cells outside the range.
    pub(crate) fn clear_col_range(&mut self, start: usize, end: usize, blank: Cell) {
        let start = start.min(self.cells.len());
        let end = end.min(self.cells.len());
        if start >= end {
            return;
        }
        self.erase(start..end, blank);
    }

    /// Clear wide pairs split by scroll-region edges (Ghostty `rowWillBeShifted`).
    /// May clear the outside half of a straddling wide; unrelated outside cells stay.
    pub(super) fn clear_wide_edges(&mut self, start: usize, end: usize, blank: Cell) {
        let len = self.cells.len();
        if start >= end || start >= len {
            return;
        }
        let end = end.min(len);
        if self.cells[start].attrs.contains(Attr::WIDE_CONT) && start > 0 {
            self.cells[start - 1] = blank;
            self.cells[start] = blank;
            self.clusters.remove(&(start - 1));
            self.links.remove(&(start - 1));
            self.links.remove(&start);
            self.underline.remove(&(start - 1));
            self.underline.remove(&start);
        }
        let last = end - 1;
        if self.cells[last].attrs.contains(Attr::WIDE) {
            self.cells[last] = blank;
            self.clusters.remove(&last);
            self.links.remove(&last);
            self.underline.remove(&last);
            if last + 1 < len {
                self.cells[last + 1] = blank;
                self.clusters.remove(&(last + 1));
                self.links.remove(&(last + 1));
                self.underline.remove(&(last + 1));
            }
        }
    }

    /// Shift `[start, end)` right by `n`, dropping off `end`; fill `[start, start+n)`.
    pub(crate) fn shift_col_range_right(
        &mut self,
        start: usize,
        end: usize,
        n: usize,
        blank: Cell,
    ) {
        let len = self.cells.len();
        let start = start.min(len);
        let end = end.min(len);
        if start >= end || n == 0 {
            return;
        }
        let n = n.min(end - start);
        self.blank = None;
        self.clear_wide_edges(start, end, blank);
        if end - start > n {
            self.cells.copy_within(start..end - n, start + n);
        }
        self.cells[start..start + n].fill(blank);
        self.clusters = std::mem::take(&mut self.clusters)
            .into_iter()
            .filter_map(|(c, text)| {
                if c < start || c >= end {
                    return Some((c, text));
                }
                let target = c + n;
                (target < end).then_some((target, text))
            })
            .collect();
        self.links = std::mem::take(&mut self.links)
            .into_iter()
            .filter_map(|(c, link)| {
                if c < start || c >= end {
                    return Some((c, link));
                }
                let target = c + n;
                (target < end).then_some((target, link))
            })
            .collect();
        self.underline = std::mem::take(&mut self.underline)
            .into_iter()
            .filter_map(|(c, color)| {
                if c < start || c >= end {
                    return Some((c, color));
                }
                let target = c + n;
                (target < end).then_some((target, color))
            })
            .collect();
        // Vacated insert cells must not keep stale metadata.
        for c in start..start + n {
            self.clusters.remove(&c);
            self.links.remove(&c);
            self.underline.remove(&c);
        }
        if self.used >= start && self.used < end {
            self.used = (self.used + n).min(end).max(self.used);
        }
        self.repair_wide(blank);
    }

    /// Shift `[start, end)` left by `n`; fill the right vacated cells.
    pub(crate) fn shift_col_range_left(&mut self, start: usize, end: usize, n: usize, blank: Cell) {
        let len = self.cells.len();
        let start = start.min(len);
        let end = end.min(len);
        if start >= end || n == 0 {
            return;
        }
        let n = n.min(end - start);
        self.blank = None;
        self.clear_wide_edges(start, end, blank);
        if end - start > n {
            self.cells.copy_within(start + n..end, start);
        }
        self.cells[end - n..end].fill(blank);
        self.clusters = std::mem::take(&mut self.clusters)
            .into_iter()
            .filter_map(|(c, text)| {
                if c < start || c >= end {
                    return Some((c, text));
                }
                if c < start + n {
                    return None;
                }
                Some((c - n, text))
            })
            .collect();
        self.links = std::mem::take(&mut self.links)
            .into_iter()
            .filter_map(|(c, link)| {
                if c < start || c >= end {
                    return Some((c, link));
                }
                if c < start + n {
                    return None;
                }
                Some((c - n, link))
            })
            .collect();
        self.underline = std::mem::take(&mut self.underline)
            .into_iter()
            .filter_map(|(c, color)| {
                if c < start || c >= end {
                    return Some((c, color));
                }
                if c < start + n {
                    return None;
                }
                Some((c - n, color))
            })
            .collect();
        for c in end - n..end {
            self.clusters.remove(&c);
            self.links.remove(&c);
            self.underline.remove(&c);
        }
        if self.used > start {
            self.used = if self.used > end {
                self.used
            } else {
                start.max(self.used.saturating_sub(n))
            };
        }
        self.repair_wide(blank);
    }

    pub(crate) fn append_text(&self, out: &mut String, range: Range<usize>) {
        if range.start >= range.end {
            return;
        }
        let len = self.cells.len();
        for col in range.start.min(len)..range.end.min(len) {
            if self.cells[col].attrs.contains(Attr::WIDE_CONT) {
                continue;
            }
            if let Some(text) = self.clusters.get(&col) {
                out.push_str(text);
            } else {
                out.push(self.cells[col].glyph());
            }
        }
        if range.end > len {
            // A trimmed history row renders its tail as background blanks,
            // starting at the requested column (not at the stored prefix).
            let synth_start = range.start.max(len);
            let glyph = self.blank.unwrap_or(Cell::EMPTY).glyph();
            for _ in synth_start..range.end {
                out.push(glyph);
            }
        }
    }

    pub(crate) fn text(&self, range: Range<usize>) -> String {
        let mut out = String::new();
        self.append_text(&mut out, range);
        out
    }

    /// Display cells for one imported row, using the same grapheme widths as
    /// `place_cluster` / `extend_grapheme` (`UnicodeWidthStr`, clamp 1..=2).
    /// Zero-width graphemes contribute 0 here; the builder rejects them.
    pub(super) fn imported_display_width(text: &str) -> usize {
        text.graphemes(true)
            .map(|g| match UnicodeWidthStr::width(g) {
                0 => 0,
                w => w.clamp(1, 2),
            })
            .sum()
    }

    /// Neutral-attribute row for inert history import. Wide clusters occupy
    /// two cells with a `WIDE_CONT` spacer, matching the print path.
    /// Returns `None` if any grapheme has display width 0 (unrepresentable)
    /// or would not fit in `cols`.
    pub(super) fn from_imported_text(cols: usize, text: &str, wrapped: bool) -> Option<Self> {
        let blank = Cell::EMPTY;
        let mut row = Self::new(cols, blank);
        let mut col = 0usize;
        for g in text.graphemes(true) {
            let raw = UnicodeWidthStr::width(g);
            if raw == 0 {
                return None;
            }
            let width = raw.clamp(1, 2);
            if col + width > cols {
                return None;
            }
            let first = g.chars().next().unwrap_or('\u{FFFD}');
            let mut cell = Cell {
                ch: first as u32,
                fg: Rgb::DEFAULT_FG,
                bg: Rgb::DEFAULT_BG,
                attrs: Attr::empty(),
            };
            if width == 2 {
                cell.attrs.insert(Attr::WIDE);
            }
            row.cells[col] = cell;
            if g.chars().nth(1).is_some() {
                row.clusters.insert(col, Arc::from(g));
            }
            if width == 2 && col + 1 < cols {
                row.cells[col + 1] = Cell {
                    ch: 0,
                    fg: cell.fg,
                    bg: cell.bg,
                    attrs: Attr((cell.attrs.0 & !Attr::WIDE) | Attr::WIDE_CONT),
                };
            }
            col += width;
        }
        row.used = col;
        row.wrapped = wrapped;
        Some(row)
    }
}
