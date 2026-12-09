//! Kitty source rectangle in image pixels.

/// Kitty source rectangle in **image pixels** (`x,y,w,h`), after intersecting
/// the specified crop with the stored image. Empty/outside crops are `None`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SourceRect {
    /// Left edge in image pixels.
    pub x: u32,
    /// Top edge in image pixels.
    pub y: u32,
    /// Width in image pixels.
    pub w: u32,
    /// Height in image pixels.
    pub h: u32,
}

impl SourceRect {
    /// Intersect a Kitty source rectangle with image bounds.
    ///
    /// Unspecified/zero `w` or `h` means the entire image width or height
    /// (spec table default), then the result is the intersection with
    /// `[0, img_w) × [0, img_h)`. Overflow uses saturating arithmetic.
    /// An empty intersection is `None` and must not fall back to the full image.
    pub fn resolve(img_w: u32, img_h: u32, x: u32, y: u32, w: u32, h: u32) -> Option<Self> {
        if img_w == 0 || img_h == 0 {
            return None;
        }
        let spec_w = if w == 0 { img_w } else { w };
        let spec_h = if h == 0 { img_h } else { h };
        if x >= img_w || y >= img_h {
            return None;
        }
        let right = x.saturating_add(spec_w).min(img_w);
        let bottom = y.saturating_add(spec_h).min(img_h);
        if right <= x || bottom <= y {
            return None;
        }
        Some(Self {
            x,
            y,
            w: right - x,
            h: bottom - y,
        })
    }

    /// Map a destination pixel in `[0, dest_w) × [0, dest_h)` onto this crop.
    pub fn sample(self, dest_x: u32, dest_y: u32, dest_w: u32, dest_h: u32) -> (u32, u32) {
        let x = if dest_w == 0 {
            self.x
        } else {
            self.x.saturating_add(
                ((u64::from(dest_x) * u64::from(self.w)) / u64::from(dest_w)) as u32,
            )
        };
        let y = if dest_h == 0 {
            self.y
        } else {
            self.y.saturating_add(
                ((u64::from(dest_y) * u64::from(self.h)) / u64::from(dest_h)) as u32,
            )
        };
        (
            x.min(self.x.saturating_add(self.w.saturating_sub(1))),
            y.min(self.y.saturating_add(self.h.saturating_sub(1))),
        )
    }

    /// Source-image pixel UVs for a destination clip (`dest_*` are offsets from
    /// the unclipped dest origin; `dest_w`/`dest_h` are the full dest size).
    pub fn uv(
        self,
        dest_x0: f32,
        dest_y0: f32,
        dest_x1: f32,
        dest_y1: f32,
        dest_w: f32,
        dest_h: f32,
    ) -> [f32; 4] {
        let sx = if dest_w > 0.0 {
            self.w as f32 / dest_w
        } else {
            0.0
        };
        let sy = if dest_h > 0.0 {
            self.h as f32 / dest_h
        } else {
            0.0
        };
        [
            self.x as f32 + dest_x0 * sx,
            self.y as f32 + dest_y0 * sy,
            self.x as f32 + dest_x1 * sx,
            self.y as f32 + dest_y1 * sy,
        ]
    }
}
