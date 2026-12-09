//! Kitty graphics Unicode placement diacritics (Ghostty `graphics_unicode.zig`).
//!
//! Table copied from Ghostty commit `332b2aef`, file
//! `src/terminal/kitty/graphics_unicode.zig`. Index is 0-based row/col/high;
//! array order defines the numeric index for each combining mark.
//!
//! Derived from:
//! <https://sw.kovidgoyal.net/kitty/_downloads/f0a0de9ec8d9ff4456206db8e0814937/rowcolumn-diacritics.txt>

pub(crate) const PLACEHOLDER: char = '\u{10EEEE}';

/// Sorted combining marks; `binary_search` index is the placement value.
pub(crate) const DIACRITICS: &[u32] = &[
    0x305, 0x30D, 0x30E, 0x310, 0x312, 0x33D, 0x33E, 0x33F, 0x346, 0x34A, 0x34B, 0x34C, 0x350,
    0x351, 0x352, 0x357, 0x35B, 0x363, 0x364, 0x365, 0x366, 0x367, 0x368, 0x369, 0x36A, 0x36B,
    0x36C, 0x36D, 0x36E, 0x36F, 0x483, 0x484, 0x485, 0x486, 0x487, 0x592, 0x593, 0x594, 0x595,
    0x597, 0x598, 0x599, 0x59C, 0x59D, 0x59E, 0x59F, 0x5A0, 0x5A1, 0x5A8, 0x5A9, 0x5AB, 0x5AC,
    0x5AF, 0x5C4, 0x610, 0x611, 0x612, 0x613, 0x614, 0x615, 0x616, 0x617, 0x657, 0x658, 0x659,
    0x65A, 0x65B, 0x65D, 0x65E, 0x6D6, 0x6D7, 0x6D8, 0x6D9, 0x6DA, 0x6DB, 0x6DC, 0x6DF, 0x6E0,
    0x6E1, 0x6E2, 0x6E4, 0x6E7, 0x6E8, 0x6EB, 0x6EC, 0x730, 0x732, 0x733, 0x735, 0x736, 0x73A,
    0x73D, 0x73F, 0x740, 0x741, 0x743, 0x745, 0x747, 0x749, 0x74A, 0x7EB, 0x7EC, 0x7ED, 0x7EE,
    0x7EF, 0x7F0, 0x7F1, 0x7F3, 0x816, 0x817, 0x818, 0x819, 0x81B, 0x81C, 0x81D, 0x81E, 0x81F,
    0x820, 0x821, 0x822, 0x823, 0x825, 0x826, 0x827, 0x829, 0x82A, 0x82B, 0x82C, 0x82D, 0x951,
    0x953, 0x954, 0xF82, 0xF83, 0xF86, 0xF87, 0x135D, 0x135E, 0x135F, 0x17DD, 0x193A, 0x1A17,
    0x1A75, 0x1A76, 0x1A77, 0x1A78, 0x1A79, 0x1A7A, 0x1A7B, 0x1A7C, 0x1B6B, 0x1B6D, 0x1B6E, 0x1B6F,
    0x1B70, 0x1B71, 0x1B72, 0x1B73, 0x1CD0, 0x1CD1, 0x1CD2, 0x1CDA, 0x1CDB, 0x1CE0, 0x1DC0, 0x1DC1,
    0x1DC3, 0x1DC4, 0x1DC5, 0x1DC6, 0x1DC7, 0x1DC8, 0x1DC9, 0x1DCB, 0x1DCC, 0x1DD1, 0x1DD2, 0x1DD3,
    0x1DD4, 0x1DD5, 0x1DD6, 0x1DD7, 0x1DD8, 0x1DD9, 0x1DDA, 0x1DDB, 0x1DDC, 0x1DDD, 0x1DDE, 0x1DDF,
    0x1DE0, 0x1DE1, 0x1DE2, 0x1DE3, 0x1DE4, 0x1DE5, 0x1DE6, 0x1DFE, 0x20D0, 0x20D1, 0x20D4, 0x20D5,
    0x20D6, 0x20D7, 0x20DB, 0x20DC, 0x20E1, 0x20E7, 0x20E9, 0x20F0, 0x2CEF, 0x2CF0, 0x2CF1, 0x2DE0,
    0x2DE1, 0x2DE2, 0x2DE3, 0x2DE4, 0x2DE5, 0x2DE6, 0x2DE7, 0x2DE8, 0x2DE9, 0x2DEA, 0x2DEB, 0x2DEC,
    0x2DED, 0x2DEE, 0x2DEF, 0x2DF0, 0x2DF1, 0x2DF2, 0x2DF3, 0x2DF4, 0x2DF5, 0x2DF6, 0x2DF7, 0x2DF8,
    0x2DF9, 0x2DFA, 0x2DFB, 0x2DFC, 0x2DFD, 0x2DFE, 0x2DFF, 0xA66F, 0xA67C, 0xA67D, 0xA6F0, 0xA6F1,
    0xA8E0, 0xA8E1, 0xA8E2, 0xA8E3, 0xA8E4, 0xA8E5, 0xA8E6, 0xA8E7, 0xA8E8, 0xA8E9, 0xA8EA, 0xA8EB,
    0xA8EC, 0xA8ED, 0xA8EE, 0xA8EF, 0xA8F0, 0xA8F1, 0xAAB0, 0xAAB2, 0xAAB3, 0xAAB7, 0xAAB8, 0xAABE,
    0xAABF, 0xAAC1, 0xFE20, 0xFE21, 0xFE22, 0xFE23, 0xFE24, 0xFE25, 0xFE26, 0x10A0F, 0x10A38,
    0x1D185, 0x1D186, 0x1D187, 0x1D188, 0x1D189, 0x1D1AA, 0x1D1AB, 0x1D1AC, 0x1D1AD, 0x1D242,
    0x1D243, 0x1D244,
];

/// Map a combining mark codepoint to its 0-based Kitty placement index.
pub(crate) fn diacritic_index(cp: u32) -> Option<u32> {
    DIACRITICS.binary_search(&cp).ok().map(|i| i as u32)
}

use crate::{
    Cell, GraphemeCell, PlaceholderFragment, render_placeholder_fragment, underline_color_at,
};

/// One Unicode placeholder run (Ghostty `graphics_unicode.Placement`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PlaceholderRun {
    pub col: u16,
    pub row: u16,
    pub image_id: u32,
    pub placement_id: u32,
    pub frag_col: u32,
    pub frag_row: u32,
    pub width: u32,
    pub height: u32,
}

/// Ghostty `IncompletePlacement` for one cell.
#[derive(Clone, Debug)]
struct Incomplete {
    col: u16,
    row: u16,
    image_id_low: u32,
    image_id_high: Option<u8>,
    placement_id: Option<u32>,
    frag_row: Option<u32>,
    frag_col: Option<u32>,
    width: u32,
}

/// Virtual placement grid request (`c`/`r` on `U=1`).
#[derive(Clone, Debug)]
pub(crate) struct VirtualSpec {
    pub image_id: u32,
    pub placement_id: u32,
    pub cols: u16,
    pub rows: u16,
    pub img_w: u32,
    pub img_h: u32,
}

/// Ghostty `RenderPlacement` for one run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RenderedFragment {
    pub image_id: u32,
    pub placement_id: u32,
    pub col: u16,
    pub row: u16,
    pub source_x: u32,
    pub source_y: u32,
    pub source_w: u32,
    pub source_h: u32,
    pub offset_x: u16,
    pub offset_y: u16,
    pub dest_w: u32,
    pub dest_h: u32,
    pub frag_col: u32,
    pub frag_row: u32,
    pub run_width: u32,
    pub req_cols: u16,
    pub req_rows: u16,
    pub grid_cols: u16,
    pub grid_rows: u16,
}

pub(crate) fn is_placeholder_cell(
    cell: Cell,
    graphemes: &[GraphemeCell],
    col: u16,
    row: u16,
) -> bool {
    if cell.ch == PLACEHOLDER as u32 {
        return true;
    }
    graphemes
        .iter()
        .any(|g| g.col == col && g.row == row && g.text.starts_with(PLACEHOLDER))
}

fn cell_text(cell: Cell, graphemes: &[GraphemeCell], col: u16, row: u16) -> String {
    if let Some(g) = graphemes.iter().find(|g| g.col == col && g.row == row) {
        return g.text.to_string();
    }
    cell.glyph().to_string()
}

fn init_incomplete(
    cell: Cell,
    graphemes: &[GraphemeCell],
    underline: &[crate::UnderlineColor],
    col: u16,
    row: u16,
) -> Incomplete {
    let pid = crate::underline_color_to_id(underline_color_at(underline, col, row));
    let mut inc = Incomplete {
        col,
        row,
        image_id_low: cell.fg.color_to_id(),
        image_id_high: None,
        placement_id: if pid == 0 { None } else { Some(pid) },
        frag_row: None,
        frag_col: None,
        width: 1,
    };
    let text = cell_text(cell, graphemes, col, row);
    let mut marks = text.chars().skip(1);
    if let Some(cp) = marks.next() {
        inc.frag_row = diacritic_index(cp as u32);
        if let Some(cp) = marks.next() {
            inc.frag_col = diacritic_index(cp as u32);
            if let Some(cp) = marks.next()
                && let Some(high) = diacritic_index(cp as u32)
                && high <= 255
            {
                inc.image_id_high = Some(high as u8);
            }
        }
    }
    inc
}

fn can_append(prev: &Incomplete, other: &Incomplete) -> bool {
    prev.image_id_low == other.image_id_low
        && prev.placement_id == other.placement_id
        && (other.frag_row.is_none() || other.frag_row == prev.frag_row)
        && (other.frag_col.is_none()
            || other.frag_col == prev.frag_col.map(|c| c.saturating_add(prev.width)))
        && (other.image_id_high.is_none() || other.image_id_high == prev.image_id_high)
}

fn complete(inc: &Incomplete) -> PlaceholderRun {
    let high = u32::from(inc.image_id_high.unwrap_or(0));
    PlaceholderRun {
        col: inc.col,
        row: inc.row,
        image_id: inc.image_id_low | (high << 24),
        placement_id: inc.placement_id.unwrap_or(0),
        frag_col: inc.frag_col.unwrap_or(0),
        frag_row: inc.frag_row.unwrap_or(0),
        width: inc.width,
        height: 1,
    }
}

/// Scan a viewport for placeholder runs. Missing marks inherit within a run
/// (Ghostty `IncompletePlacement.append`); a new run defaults row/col to 0.
pub(crate) fn collect_runs(
    cells: &[Cell],
    cols: u16,
    rows: u16,
    graphemes: &[GraphemeCell],
    underline: &[crate::UnderlineColor],
) -> Vec<PlaceholderRun> {
    let cols_n = cols as usize;
    let rows_n = rows as usize;
    let mut out = Vec::new();
    for r in 0..rows_n {
        let mut run: Option<Incomplete> = None;
        for c in 0..cols_n {
            let cell = cells.get(r * cols_n + c).copied().unwrap_or_default();
            if !is_placeholder_cell(cell, graphemes, c as u16, r as u16) {
                if let Some(prev) = run.take() {
                    out.push(complete(&prev));
                }
                continue;
            }
            let curr = init_incomplete(cell, graphemes, underline, c as u16, r as u16);
            if let Some(prev) = run.as_mut() {
                if can_append(prev, &curr) {
                    prev.width += 1;
                    continue;
                }
                out.push(complete(prev));
            }
            let mut started = curr;
            if started.frag_row.is_none() {
                started.frag_row = Some(0);
            }
            if started.frag_col.is_none() {
                started.frag_col = Some(0);
            }
            run = Some(started);
        }
        if let Some(prev) = run.take() {
            out.push(complete(&prev));
        }
    }
    out
}

fn pick_virtual<'a>(run: &PlaceholderRun, virtuals: &'a [VirtualSpec]) -> Option<&'a VirtualSpec> {
    if run.placement_id > 0 {
        virtuals
            .iter()
            .find(|v| v.image_id == run.image_id && v.placement_id == run.placement_id)
    } else {
        virtuals.iter().find(|v| v.image_id == run.image_id)
    }
}

/// Ghostty `Placement.renderPlacement` (graphics_unicode.zig) for one run.
pub(crate) fn render_fragment(
    run: &PlaceholderRun,
    spec: &VirtualSpec,
    cell_w: u32,
    cell_h: u32,
) -> Option<RenderedFragment> {
    let geom = render_placeholder_fragment(
        PlaceholderFragment {
            frag_col: run.frag_col,
            frag_row: run.frag_row,
            width: run.width,
            height: run.height,
            req_cols: spec.cols,
            req_rows: spec.rows,
        },
        spec.img_w,
        spec.img_h,
        cell_w,
        cell_h,
    )?;
    Some(RenderedFragment {
        image_id: run.image_id,
        placement_id: run.placement_id,
        col: run.col,
        row: run.row,
        source_x: geom.source_x,
        source_y: geom.source_y,
        source_w: geom.source_w,
        source_h: geom.source_h,
        offset_x: geom.offset_x,
        offset_y: geom.offset_y,
        dest_w: geom.dest_w,
        dest_h: geom.dest_h,
        frag_col: run.frag_col,
        frag_row: run.frag_row,
        run_width: run.width,
        req_cols: spec.cols,
        req_rows: spec.rows,
        grid_cols: geom.grid_cols,
        grid_rows: geom.grid_rows,
    })
}

/// Resolve runs against virtual specs. Missing/deleted virtuals are skipped.
/// Snapshot-cell `render_fragment` may be empty (letterbox / zero-rounded
/// source); the raw run + requested `c`/`r` are still kept so the painter
/// can decide visibility via `paint_src`.
pub(crate) fn render_runs(
    runs: &[PlaceholderRun],
    virtuals: &[VirtualSpec],
    cell_w: u32,
    cell_h: u32,
) -> Vec<RenderedFragment> {
    let mut out = Vec::new();
    for run in runs {
        let Some(spec) = pick_virtual(run, virtuals) else {
            continue;
        };
        if let Some(frag) = render_fragment(run, spec, cell_w, cell_h) {
            out.push(frag);
            continue;
        }
        out.push(RenderedFragment {
            image_id: run.image_id,
            placement_id: run.placement_id,
            col: run.col,
            row: run.row,
            source_x: 0,
            source_y: 0,
            source_w: 0,
            source_h: 0,
            offset_x: 0,
            offset_y: 0,
            dest_w: 0,
            dest_h: 0,
            frag_col: run.frag_col,
            frag_row: run.frag_row,
            run_width: run.width,
            req_cols: spec.cols,
            req_rows: spec.rows,
            grid_cols: spec.cols,
            grid_rows: spec.rows,
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diacritic_table_matches_ghostty_first_and_last() {
        assert_eq!(DIACRITICS.len(), 297);
        assert_eq!(diacritic_index(0x0305), Some(0));
        assert_eq!(diacritic_index(0x030D), Some(1));
        assert_eq!(diacritic_index(0x030E), Some(2));
        assert_eq!(diacritic_index(0x0310), Some(3));
        assert_eq!(diacritic_index(0x1D244), Some(296));
        assert_eq!(diacritic_index(0x0041), None);
    }

    fn run(frag_col: u32, frag_row: u32, width: u32) -> PlaceholderRun {
        PlaceholderRun {
            col: 0,
            row: 0,
            image_id: 42,
            placement_id: 0,
            frag_col,
            frag_row,
            width,
            height: 1,
        }
    }

    #[test]
    fn fragment_grid_4x2_into_4x2_cells_matches_ghostty_aspect_fit() {
        let spec = VirtualSpec {
            image_id: 42,
            placement_id: 0,
            cols: 4,
            rows: 2,
            img_w: 4,
            img_h: 2,
        };
        let frag = render_fragment(&run(0, 0, 1), &spec, 8, 16).expect("frag");
        assert_eq!(
            (frag.source_x, frag.source_y, frag.source_w, frag.source_h),
            (0, 0, 1, 1)
        );
        assert_eq!((frag.offset_x, frag.offset_y), (0, 8));
        assert_eq!((frag.dest_w, frag.dest_h), (8, 8));
        assert_eq!((frag.req_cols, frag.req_rows, frag.run_width), (4, 2, 1));
        let row1 = render_fragment(&run(0, 1, 1), &spec, 8, 16).expect("row1");
        assert_eq!(
            (row1.source_x, row1.source_y, row1.source_w, row1.source_h),
            (0, 1, 1, 1)
        );
        assert_eq!((row1.offset_x, row1.offset_y), (0, 0));
        assert_eq!((row1.dest_w, row1.dest_h), (8, 8));

        // CC review: 1×4, c=4/r=2, run col=1,row=0,width=1 at 8×16.
        let tall = VirtualSpec {
            image_id: 42,
            placement_id: 0,
            cols: 4,
            rows: 2,
            img_w: 1,
            img_h: 4,
        };
        let partial = render_fragment(&run(1, 0, 1), &tall, 8, 16).expect("partial");
        assert_eq!((partial.dest_w, partial.dest_h), (4, 16));
        assert_eq!((partial.offset_x, partial.offset_y), (4, 0));
        let partial_r1 = render_fragment(&run(1, 1, 1), &tall, 8, 16).expect("partial row1");
        assert_eq!((partial_r1.dest_w, partial_r1.dest_h), (4, 16));
        assert_eq!((partial_r1.offset_x, partial_r1.offset_y), (4, 0));
        assert_eq!(
            (
                partial_r1.source_x,
                partial_r1.source_y,
                partial_r1.source_w,
                partial_r1.source_h
            ),
            (0, 2, 1, 2)
        );
        assert!(
            render_fragment(&run(0, 0, 1), &tall, 8, 16).is_none(),
            "pure left padding omitted"
        );
        assert!(
            render_fragment(&run(3, 0, 1), &tall, 8, 16).is_none(),
            "pure right padding omitted"
        );
        assert!(
            render_fragment(&run(10, 0, 1), &tall, 8, 16).is_none(),
            "out-of-range col omitted"
        );
        let clip = render_fragment(&run(1, 0, 2), &tall, 8, 16).expect("clip");
        assert_eq!((clip.dest_w, clip.dest_h, clip.offset_x), (8, 16, 4));

        // CC review: 40×20 omitted c/r at painter 8×16 (not snapshot 1×1).
        let implicit = VirtualSpec {
            image_id: 42,
            placement_id: 0,
            cols: 0,
            rows: 0,
            img_w: 40,
            img_h: 20,
        };
        let g0 = render_fragment(&run(0, 0, 1), &implicit, 8, 16).expect("implicit");
        assert_eq!((g0.grid_cols, g0.grid_rows), (5, 2));
        assert_eq!(
            (g0.source_x, g0.source_y, g0.source_w, g0.source_h),
            (0, 0, 8, 10)
        );
        assert_eq!(
            (g0.dest_w, g0.dest_h, g0.offset_x, g0.offset_y),
            (8, 10, 0, 6)
        );
        let g1 = render_fragment(&run(0, 1, 1), &implicit, 8, 16).expect("implicit row1");
        assert_eq!(
            (g1.source_x, g1.source_y, g1.source_w, g1.source_h),
            (0, 10, 8, 10)
        );
        assert_eq!(
            (g1.dest_w, g1.dest_h, g1.offset_x, g1.offset_y),
            (8, 10, 0, 0)
        );
        assert_eq!((g0.req_cols, g0.req_rows), (0, 0));
    }
}
