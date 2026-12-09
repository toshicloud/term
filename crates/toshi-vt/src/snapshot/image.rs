//! Inline image placements and their paint bands.

use super::placeholder::{PlaceholderFragment, render_placeholder_fragment};
use super::source_rect::SourceRect;
use std::sync::Arc;

/// An image placed in the terminal grid.
#[derive(Clone, Debug)]
pub struct InlineImage {
    /// Image identifier.
    pub id: u32,
    /// Placement identifier.
    pub placement_id: u32,
    /// Column of the placement.
    pub col: u16,
    /// Row of the placement.
    pub row: i32,
    /// Pin: Kitty `c`. Placeholder fragment: requested virtual `c` (0 = omitted).
    pub cols: u16,
    /// Pin: Kitty `r`. Placeholder fragment: requested virtual `r` (0 = omitted).
    pub rows: u16,
    /// Horizontal pixel offset within the starting cell.
    pub offset_x: u16,
    /// Vertical pixel offset within the starting cell.
    pub offset_y: u16,
    /// Kitty `x` — source-rectangle left in image pixels. Distinct from `X`.
    pub source_x: u32,
    /// Kitty `y` — source-rectangle top in image pixels. Distinct from `Y`.
    pub source_y: u32,
    /// Kitty `w` — source width; `0` means the entire image width before clip.
    pub source_w: u32,
    /// Kitty `h` — source height; `0` means the entire image height before clip.
    pub source_h: u32,
    /// Kitty `z` — signed placement z-index. Default `0` (above text).
    pub z: i32,
    /// Snapshot-cell dest for Unicode-placeholder fragments (host/dump).
    /// `0` means derive from `cols`/`rows`/crop (`pixel_size`). Painters
    /// recompute via [`Self::paint_src`] from the raw run, not this dest.
    pub dest_w: u32,
    /// Destination height in pixels.
    pub dest_h: u32,
    /// Raw placeholder-run fragment origin (Ghostty `Placement.col` / `.row`).
    pub frag_col: u32,
    /// Raw placeholder-run fragment row.
    pub frag_row: u32,
    /// Raw run width in cells. `0` = not a Unicode-placeholder fragment.
    pub run_width: u32,
    /// Shared image data.
    pub data: Arc<ImageData>,
}

/// Ghostty `minInt(i32) / 2`. Placements with `z` below this draw behind cell backgrounds.
pub const KITTY_BELOW_BACKGROUND_Z: i32 = i32::MIN / 2;

/// Paint bands from Ghostty `src/renderer/image.zig` 375–391.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageZBand {
    /// Drawn beneath cell backgrounds.
    BelowBackground,
    /// Drawn above backgrounds and beneath text.
    BelowText,
    /// Drawn above text.
    AboveText,
}

/// Encoding of image bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageFormat {
    /// PNG file data.
    Png,
    /// Raw 8-bit RGB pixels.
    Rgb,
    /// Raw 8-bit RGBA pixels.
    Rgba,
}

/// Image payload.
#[derive(Clone, Debug)]
pub struct ImageData {
    /// Encoding of `bytes`.
    pub format: ImageFormat,
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// Image bytes.
    pub bytes: Arc<[u8]>,
}

impl InlineImage {
    /// Resolved source crop. `None` for an empty or outside rectangle.
    pub fn source_rect(&self) -> Option<SourceRect> {
        SourceRect::resolve(
            self.data.width,
            self.data.height,
            self.source_x,
            self.source_y,
            self.source_w,
            self.source_h,
        )
    }

    /// Size in cells covered by the image for the given cell size.
    pub fn cell_extent(&self, cw: u32, ch: u32) -> (u32, u32) {
        let (width, height) = self.pixel_size(cw, ch);
        if width == 0 || height == 0 {
            return (0, 0);
        }
        (
            width
                .saturating_add(u32::from(self.offset_x))
                .div_ceil(cw.max(1)),
            height
                .saturating_add(u32::from(self.offset_y))
                .div_ceil(ch.max(1)),
        )
    }

    /// Destination size in pixels for the given cell size.
    pub fn pixel_size(&self, cw: u32, ch: u32) -> (u32, u32) {
        if self.dest_w > 0 && self.dest_h > 0 {
            return (self.dest_w, self.dest_h);
        }
        let Some(src) = self.source_rect() else {
            return (0, 0);
        };
        match (self.cols, self.rows) {
            (0, 0) => (src.w, src.h),
            (cols, 0) => {
                let w = u32::from(cols) * cw;
                (
                    w,
                    ((w as f64 * src.h as f64 / src.w.max(1) as f64).ceil() as u32).max(1),
                )
            }
            (0, rows) => {
                let h = u32::from(rows) * ch;
                (
                    ((h as f64 * src.w as f64 / src.h.max(1) as f64).ceil() as u32).max(1),
                    h,
                )
            }
            (cols, rows) => (u32::from(cols) * cw, u32::from(rows) * ch),
        }
    }

    /// Dest rect at the painter's cell size. Unicode fragments keep the raw
    /// run and requested `c`/`r` and recompute Ghostty `renderPlacement` here.
    pub fn paint_rect(&self, cw: u32, ch: u32) -> (u32, u32, u16, u16) {
        match self.paint_src(cw, ch) {
            Some((_, dest_w, dest_h, offset_x, offset_y)) => (dest_w, dest_h, offset_x, offset_y),
            None => (0, 0, 0, 0),
        }
    }

    /// Source crop + dest/offset at the painter cell size.
    ///
    /// Placeholder fragments (`run_width > 0`) use
    /// [`render_placeholder_fragment`]. Pins use the stored crop and
    /// [`Self::pixel_size`].
    pub fn paint_src(&self, cw: u32, ch: u32) -> Option<(SourceRect, u32, u32, u16, u16)> {
        let cw = cw.max(1);
        let ch = ch.max(1);
        if self.run_width > 0 {
            let geom = render_placeholder_fragment(
                PlaceholderFragment {
                    frag_col: self.frag_col,
                    frag_row: self.frag_row,
                    width: self.run_width,
                    height: 1,
                    req_cols: self.cols,
                    req_rows: self.rows,
                },
                self.data.width,
                self.data.height,
                cw,
                ch,
            )?;
            if geom.source_w == 0 || geom.source_h == 0 {
                return None;
            }
            return Some((
                SourceRect {
                    x: geom.source_x,
                    y: geom.source_y,
                    w: geom.source_w,
                    h: geom.source_h,
                },
                geom.dest_w,
                geom.dest_h,
                geom.offset_x,
                geom.offset_y,
            ));
        }
        let src = self.source_rect()?;
        let (w, h) = self.pixel_size(cw, ch);
        if w == 0 || h == 0 {
            return None;
        }
        Some((src, w, h, self.offset_x, self.offset_y))
    }

    /// Ghostty bands: `z < -1073741824` behind cell backgrounds; remaining `z < 0`
    /// between backgrounds and text; `z >= 0` above text.
    pub fn z_band(&self) -> ImageZBand {
        if self.z < KITTY_BELOW_BACKGROUND_Z {
            ImageZBand::BelowBackground
        } else if self.z < 0 {
            ImageZBand::BelowText
        } else {
            ImageZBand::AboveText
        }
    }
}

/// Indices in Ghostty order: ascending `z`, then image id.
pub fn image_z_order(images: &[InlineImage]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..images.len()).collect();
    order.sort_by(|&a, &b| {
        images[a]
            .z
            .cmp(&images[b].z)
            .then(images[a].id.cmp(&images[b].id))
    });
    order
}
