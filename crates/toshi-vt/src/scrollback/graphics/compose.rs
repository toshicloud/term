use super::*;

use crate::scrollback::placeholder::{self, VirtualSpec};

use super::placement::{ParentIndex, prune_orphans};
use crate::{Cell, GraphemeCell, GridPosition, UnderlineColor};

impl GraphicsStore {
    #[allow(
        clippy::too_many_arguments,
        reason = "one image pass needs the cell and grapheme slices, viewport geometry, underline array, cell size and alternate-screen flag"
    )]
    pub(crate) fn placeholder_images(
        &self,
        cells: &[Cell],
        cols: u16,
        rows: u16,
        graphemes: &[GraphemeCell],
        underline: &[UnderlineColor],
        cell: (u32, u32),
        alt: bool,
    ) -> Vec<InlineImage> {
        let virtuals = if alt {
            &self.virtual_alternate
        } else {
            &self.virtual_normal
        };
        if virtuals.is_empty() {
            return Vec::new();
        }
        let specs: Vec<VirtualSpec> = virtuals
            .iter()
            .filter_map(|v| {
                let data = self.data.get(&v.id)?;
                Some(VirtualSpec {
                    image_id: v.id,
                    placement_id: v.placement_id,
                    cols: v.cols,
                    rows: v.rows,
                    img_w: data.width,
                    img_h: data.height,
                })
            })
            .collect();
        let runs = placeholder::collect_runs(cells, cols, rows, graphemes, underline);
        // Dump dest/source may be empty; raw run + requested c/r stay so
        // paint_src at the painter cell is the visibility authority.
        placeholder::render_runs(&runs, &specs, cell.0, cell.1)
            .into_iter()
            .filter_map(|frag| {
                let data = self.current_data(frag.image_id)?;
                Some(InlineImage {
                    id: frag.image_id,
                    placement_id: frag.placement_id,
                    col: frag.col,
                    row: i32::from(frag.row),
                    cols: frag.req_cols,
                    rows: frag.req_rows,
                    offset_x: frag.offset_x,
                    offset_y: frag.offset_y,
                    source_x: frag.source_x,
                    source_y: frag.source_y,
                    source_w: frag.source_w,
                    source_h: frag.source_h,
                    z: -1,
                    dest_w: frag.dest_w,
                    dest_h: frag.dest_h,
                    frag_col: frag.frag_col,
                    frag_row: frag.frag_row,
                    run_width: frag.run_width,
                    data,
                })
            })
            .collect()
    }

    pub(crate) fn snapshot(
        &self,
        top: u32,
        rows: u16,
        alt: bool,
        cell: (u32, u32),
    ) -> Vec<InlineImage> {
        let placements = if alt { &self.alternate } else { &self.normal };
        let index = placements
            .iter()
            .any(|placed| placed.parent.is_some())
            .then(|| ParentIndex::new(placements));
        placements
            .iter()
            .enumerate()
            .filter_map(|(i, placed)| {
                let mut image = placed.image.clone();
                if let Some(index) = &index
                    && placed.parent.is_some()
                {
                    (image.col, image.row) = index.resolve(placements, i);
                }
                image.row = image.row.saturating_sub(top as i32);
                let height = image.cell_extent(cell.0, cell.1).1;
                (image.row < i32::from(rows) && i64::from(image.row) + i64::from(height) > 0)
                    .then_some(image)
            })
            .collect()
    }

    pub(crate) fn clear_alt(&mut self) {
        self.alternate.clear();
        self.virtual_alternate.clear();
    }
    pub(crate) fn set_viewport(&mut self, top: i32, rows: u16, cell: (u32, u32)) {
        self.viewport = (top, rows, cell);
    }
    /// Remove every placement whose resolved cell rectangle intersects
    /// `top..=bottom` × `left..=right`, plus its relative descendants.
    /// Returns whether any placement was removed.
    pub(crate) fn erase_rect(
        &mut self,
        alt: bool,
        top: i32,
        left: u16,
        bottom: i32,
        right: u16,
        cell: (u32, u32),
    ) -> bool {
        if top > bottom || left > right {
            return false;
        }
        let images = if alt {
            &mut self.alternate
        } else {
            &mut self.normal
        };
        // Resolve positions and parent links against the placements as they
        // are now: once a parent is gone, a `Q=0` child would re-bind to the
        // next placement of the same image instead of following it out.
        let index = images
            .iter()
            .any(|placed| placed.parent.is_some())
            .then(|| ParentIndex::new(images));
        let mut erase: Vec<bool> = images
            .iter()
            .enumerate()
            .map(|(i, placed)| {
                let image = &placed.image;
                let (col, row) = match &index {
                    Some(index) if placed.parent.is_some() => index.resolve(images, i),
                    _ => (image.col, image.row),
                };
                let (w, h) = image.cell_extent(cell.0, cell.1);
                let image_bottom = i64::from(row) + i64::from(h);
                let image_right = u64::from(col) + u64::from(w);
                !(row > bottom
                    || image_bottom <= i64::from(top)
                    || col > right
                    || image_right <= u64::from(left))
            })
            .collect();
        // Erased parents take their relative children with them,
        // transitively, through the pre-removal parent graph.
        if let Some(index) = &index {
            let parents: Vec<Option<usize>> = images
                .iter()
                .enumerate()
                .map(|(i, placed)| {
                    placed
                        .parent
                        .and_then(|link| index.find(&link))
                        .filter(|&j| j != i)
                })
                .collect();
            let mut changed = true;
            while changed {
                changed = false;
                for (i, parent) in parents.iter().enumerate() {
                    if !erase[i] && parent.is_some_and(|j| erase[j]) {
                        erase[i] = true;
                        changed = true;
                    }
                }
            }
        }
        if !erase.contains(&true) {
            return false;
        }
        let mut flags = erase.into_iter();
        images.retain(|_| !flags.next().unwrap_or(false));
        prune_orphans(images);
        true
    }
    pub(crate) fn discard_history_row(&mut self, cell: (u32, u32)) {
        self.discard_history_rows(1, cell);
    }
    /// Shift every normal-screen image up by `count` rows in one pass,
    /// dropping those whose bottom edge ends at or above row 0.
    pub(crate) fn discard_history_rows(&mut self, count: usize, cell: (u32, u32)) {
        if count == 0 {
            return;
        }
        let delta = i64::try_from(count).unwrap_or(i64::MAX);
        self.normal.retain_mut(|placed| {
            let image = &mut placed.image;
            let shifted = i64::from(image.row).saturating_sub(delta);
            let bottom = shifted.saturating_add(i64::from(image.cell_extent(cell.0, cell.1).1));
            if bottom <= 0 {
                return false;
            }
            image.row = i32::try_from(shifted).unwrap_or(i32::MIN);
            true
        });
    }
    pub(crate) fn scroll_alt(&mut self, top: u16, bottom: u16, delta: i32) {
        self.alternate.retain_mut(|placed| {
            let image = &mut placed.image;
            if image.row >= i32::from(top) && image.row <= i32::from(bottom) {
                image.row += delta;
                image.row >= i32::from(top) && image.row <= i32::from(bottom)
            } else {
                true
            }
        });
    }
    pub(crate) fn anchors(&self) -> Vec<Option<GridPosition>> {
        self.normal
            .iter()
            .map(|placed| {
                Some(GridPosition {
                    row: placed.image.row.max(0) as u32,
                    col: placed.image.col,
                })
            })
            .collect()
    }
    pub(crate) fn restore_anchors(&mut self, anchors: &[Option<GridPosition>]) {
        let mut i = 0;
        self.normal.retain_mut(|placed| {
            let image = &mut placed.image;
            let position = anchors[i];
            i += 1;
            if let Some(position) = position {
                image.row = position.row as i32 + image.row.min(0);
                image.col = position.col;
                true
            } else {
                false
            }
        });
    }
}
