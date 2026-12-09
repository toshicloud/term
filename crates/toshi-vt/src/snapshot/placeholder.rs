//! Kitty Unicode placeholder (`U+10EEEE`) fragment geometry.

/// Kitty Unicode placeholder (`U+10EEEE`). Glyph/decoration painting is
/// suppressed; image id lives in fg (`Rgb::color_to_id`).
pub const KITTY_PLACEHOLDER: char = '\u{10EEEE}';

/// Raw Unicode-placeholder run plus requested virtual grid (`c`/`r`; 0 = omitted).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlaceholderFragment {
    /// Column offset of the fragment within the placeholder image grid.
    pub frag_col: u32,
    /// Row offset of the fragment within the placeholder image grid.
    pub frag_row: u32,
    /// Fragment width in cells.
    pub width: u32,
    /// Fragment height in cells.
    pub height: u32,
    /// Requested grid width in columns.
    pub req_cols: u16,
    /// Requested grid height in rows.
    pub req_rows: u16,
}

/// Ghostty `RenderPlacement` at a concrete cell size.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlaceholderGeometry {
    /// Source rectangle left edge in image pixels.
    pub source_x: u32,
    /// Source rectangle top edge in image pixels.
    pub source_y: u32,
    /// Source rectangle width in image pixels.
    pub source_w: u32,
    /// Source rectangle height in image pixels.
    pub source_h: u32,
    /// Horizontal pixel offset of the destination.
    pub offset_x: u16,
    /// Vertical pixel offset of the destination.
    pub offset_y: u16,
    /// Destination width in pixels.
    pub dest_w: u32,
    /// Destination height in pixels.
    pub dest_h: u32,
    /// Grid width of the placement in columns.
    pub grid_cols: u16,
    /// Grid height of the placement in rows.
    pub grid_rows: u16,
}

/// Ghostty `graphics_unicode.zig` `Placement.grid` + `renderPlacement`.
pub fn render_placeholder_fragment(
    frag: PlaceholderFragment,
    img_w: u32,
    img_h: u32,
    cell_w: u32,
    cell_h: u32,
) -> Option<PlaceholderGeometry> {
    if img_w == 0 || img_h == 0 || cell_w == 0 || cell_h == 0 {
        return None;
    }
    if frag.width == 0 || frag.height == 0 {
        return None;
    }
    let mut rows = u32::from(frag.req_rows);
    let mut columns = u32::from(frag.req_cols);
    if rows == 0 {
        rows = img_h.saturating_add(cell_h - 1) / cell_h;
    }
    if columns == 0 {
        columns = img_w.saturating_add(cell_w - 1) / cell_w;
    }
    if rows == 0 || columns == 0 {
        return None;
    }
    let img_w = img_w as f64;
    let img_h = img_h as f64;
    let p_rows_px = (rows * cell_h) as f64;
    let p_cols_px = (columns * cell_w) as f64;
    let (x_scale, y_scale, x_off, y_off) = if img_w * p_rows_px > img_h * p_cols_px {
        let x_scale = p_cols_px / img_w.max(1.0);
        let y_scale = x_scale;
        let y_off = (p_rows_px - img_h * y_scale) / 2.0;
        (x_scale, y_scale, 0.0, y_off)
    } else {
        let y_scale = p_rows_px / img_h.max(1.0);
        let x_scale = y_scale;
        let x_off = (p_cols_px - img_w * x_scale) / 2.0;
        (x_scale, y_scale, x_off, 0.0)
    };
    if x_scale == 0.0 || y_scale == 0.0 {
        return None;
    }
    let img_x_off = x_off / x_scale;
    let img_y_off = y_off / y_scale;
    let img_scaled_w = img_w + img_x_off * 2.0;
    let img_scaled_h = img_h + img_y_off * 2.0;
    let vp_w = frag.width as f64;
    let vp_h = frag.height as f64;
    let vp_col = frag.frag_col as f64;
    let vp_row = frag.frag_row as f64;
    let mut src_x = img_scaled_w * (vp_col / columns as f64);
    let mut src_y = img_scaled_h * (vp_row / rows as f64);
    let mut src_w = img_scaled_w * (vp_w / columns as f64);
    let mut src_h = img_scaled_h * (vp_h / rows as f64);
    let mut dest_x_off = 0.0;
    let mut dest_y_off = 0.0;
    let mut dest_w = (frag.width * cell_w) as f64;
    let mut dest_h = (frag.height * cell_h) as f64;
    if src_y < img_y_off {
        let offset = img_y_off - src_y;
        src_h -= offset;
        dest_y_off = offset;
        dest_h -= offset * y_scale;
        src_y = 0.0;
        if src_h > img_h {
            src_h = img_h;
            dest_h = img_h * y_scale;
        }
    } else if src_y + src_h > img_scaled_h - img_y_off {
        src_y -= img_y_off;
        src_h = img_scaled_h - img_y_off - src_y;
        src_h -= img_y_off;
        dest_h = src_h * y_scale;
    } else {
        src_y -= img_y_off;
    }
    if src_x < img_x_off {
        let offset = img_x_off - src_x;
        src_w -= offset;
        dest_x_off = offset;
        dest_w -= offset * x_scale;
        src_x = 0.0;
        if src_w > img_w {
            src_w = img_w;
            dest_w = img_w * x_scale;
        }
    } else if src_x + src_w > img_scaled_w - img_x_off {
        src_x -= img_x_off;
        src_w = img_scaled_w - img_x_off - src_x;
        src_w -= img_x_off;
        dest_w = src_w * x_scale;
    } else {
        src_x -= img_x_off;
    }
    if src_w <= 0.0 || src_h <= 0.0 {
        return None;
    }
    let dest_w = dest_w.round() as u32;
    let dest_h = dest_h.round() as u32;
    if dest_w == 0 || dest_h == 0 {
        return None;
    }
    Some(PlaceholderGeometry {
        source_x: src_x.round() as u32,
        source_y: src_y.round() as u32,
        source_w: src_w.round() as u32,
        source_h: src_h.round() as u32,
        offset_x: (dest_x_off * x_scale).round() as u16,
        offset_y: (dest_y_off * y_scale).round() as u16,
        dest_w,
        dest_h,
        grid_cols: columns.min(u32::from(u16::MAX)) as u16,
        grid_rows: rows.min(u32::from(u16::MAX)) as u16,
    })
}
