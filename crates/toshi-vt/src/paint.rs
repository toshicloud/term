//! Generic owned paint primitives. No tab identity, workspace ids, or hit policy.
//!
//! Presenters (winit strip, later others) emit these. wgpu/soft execute them
//! without interpreting UI tab state.

/// Axis-aligned box in **physical** px. Origin is defined by the presenter
/// (winit tab strip: top-left of the 32px strip).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PaintRect {
    /// Left edge.
    pub x: f32,
    /// Top edge.
    pub y: f32,
    /// Width.
    pub w: f32,
    /// Height.
    pub h: f32,
}

impl PaintRect {
    /// Whether the point lies inside the rectangle.
    pub fn contains(self, x: f32, y: f32) -> bool {
        x >= self.x && y >= self.y && x < self.x + self.w && y < self.y + self.h
    }

    /// Overlapping area of the two rectangles, if any.
    pub fn intersect(self, other: Self) -> Option<Self> {
        let x0 = self.x.max(other.x);
        let y0 = self.y.max(other.y);
        let x1 = (self.x + self.w).min(other.x + other.w);
        let y1 = (self.y + self.h).min(other.y + other.h);
        let w = x1 - x0;
        let h = y1 - y0;
        if w > 0.0 && h > 0.0 {
            Some(Self { x: x0, y: y0, w, h })
        } else {
            None
        }
    }
}

/// Owned draw command. No closures. Safe to clone onto a render worker.
#[derive(Clone, Debug, PartialEq)]
pub enum PaintCmd {
    /// Fill a rectangle with a solid color.
    Fill {
        /// Area to fill.
        rect: PaintRect,
        /// RGBA fill color.
        color: [u8; 4],
    },
    /// Draw a run of text.
    Text {
        /// Layout rectangle of the text.
        rect: PaintRect,
        /// Clipping rectangle.
        clip: PaintRect,
        /// Text to draw.
        text: String,
        /// RGBA text color.
        color: [u8; 4],
    },
}

/// One presenter frame: revision plus an owned primitive list.
/// Renderers walk `cmds` only; they must not read tab ids or `active`.
#[derive(Clone, Debug, PartialEq)]
pub struct PaintFrame {
    /// Revision number of the overlay contents.
    pub revision: u64,
    /// Scale factor the frame was laid out for.
    pub scale: f32,
    /// Cell width used for layout.
    pub cell_w: f32,
    /// Cell height used for layout.
    pub cell_h: f32,
    /// Area of the painted strip.
    pub strip: PaintRect,
    /// Draw commands in paint order.
    pub cmds: Vec<PaintCmd>,
}

/// Chrome measurements consumed by renderers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ChromeMetrics {
    /// Tab bar height in lines.
    pub tab_lines: u16,
    /// Status area height in lines.
    pub status_lines: u16,
    /// Tab padding in pixels.
    pub tab_padding_px: u32,
    /// Scrollbar width in pixels.
    pub scrollbar_px: u32,
}

/// One `[font.symbol_map]` rule: codepoints `first..=last` shape with `family`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct SymbolMapping {
    /// First codepoint of the range.
    pub first: u32,
    /// Last codepoint of the range.
    pub last: u32,
    /// Font family used for the range.
    pub family: String,
}

/// Font selection for rendering.
#[derive(Clone, Debug, PartialEq)]
pub struct FontSettings {
    /// Primary font family.
    pub family: String,
    /// Font size.
    pub size: f32,
    /// Whether ligatures are enabled.
    pub ligatures: bool,
    /// Narrowest range first; a renderer uses the first rule that contains the codepoint.
    pub symbol_map: Vec<SymbolMapping>,
}

/// Settings used to create and configure a renderer.
#[derive(Clone, Debug, PartialEq)]
pub struct RendererConfig {
    /// Font settings.
    pub font: FontSettings,
    /// Chrome measurements.
    pub chrome: ChromeMetrics,
    /// Physical pixels reserved above native tab chrome for a child webview.
    /// Zero for winit/Swift. Not a fake shrink of `NativeWindow::inner_size`.
    pub toolbar_px: u32,
    /// Symmetric physical inset left/right of the aggregate terminal grid.
    pub padding_x_px: u32,
    /// Symmetric physical inset above/below the aggregate terminal grid
    /// (inside toolbar/tab/status/search bands, not native sibling bars).
    pub padding_y_px: u32,
    /// Opacity of unfocused split terminal content (`0.0..=1.0`). `1` is
    /// unchanged. Overlay alpha is `1 - opacity` toward `palette.bg`.
    pub unfocused_split_opacity: f32,
    /// Default terminal-background alpha on the **renderer’s own** target
    /// (`0.0..=1.0`). `1` is the opaque fast path. Values below 1 establish
    /// that alpha once (associated clear / replace); explicit cell backgrounds, inverse,
    /// selection, cursor, and chrome stay opaque. Glyph and image coverage is
    /// not multiplied by this value. Not a desktop/compositor transparency
    /// claim.
    pub background_opacity: f32,
}

/// Cached cell/chrome metrics for PTY grid, hit-testing, and IME geometry.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RendererMetrics {
    /// Cell size in physical pixels as (width, height).
    pub cell: (u32, u32),
    /// Physical pixels of the reserved toolbar band (child webview). Zero if none.
    pub toolbar: u32,
    /// Chrome height in physical pixels.
    pub chrome: u32,
    /// Status area height in physical pixels.
    pub status: u32,
    /// Scrollbar width in physical pixels.
    pub scrollbar: u32,
    /// Symmetric physical padding left/right of the terminal grid.
    pub padding_x: u32,
    /// Symmetric physical padding above/below the terminal grid (below
    /// [`Self::cells_top`], above status/search).
    pub padding_y: u32,
}

impl Default for RendererMetrics {
    fn default() -> Self {
        Self {
            cell: (9, 19),
            toolbar: 0,
            chrome: 0,
            status: 0,
            scrollbar: 0,
            padding_x: 0,
            padding_y: 0,
        }
    }
}

impl RendererMetrics {
    /// First pixel row of the native tab strip (below the toolbar band).
    pub fn chrome_top(self) -> u32 {
        self.toolbar
    }

    /// First pixel row of the terminal content band (toolbar + tab strip).
    /// Padding gutters begin here; cell origin is [`Self::grid_origin`].
    pub fn cells_top(self) -> u32 {
        self.toolbar.saturating_add(self.chrome)
    }

    /// Top-left pixel of cell (0,0), including physical padding insets.
    pub fn grid_origin(self) -> (u32, u32) {
        (
            self.padding_x,
            self.cells_top().saturating_add(self.padding_y),
        )
    }

    /// Horizontal origin of the cell grid (left padding).
    pub fn grid_origin_x(self) -> u32 {
        self.padding_x
    }

    /// Vertical origin of the cell grid (cells_top + top padding).
    pub fn grid_origin_y(self) -> u32 {
        self.cells_top().saturating_add(self.padding_y)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paint_cmds_are_tab_blind_owned_primitives() {
        let frame = PaintFrame {
            revision: 2,
            scale: 1.25,
            cell_w: 10.0,
            cell_h: 20.0,
            strip: PaintRect {
                x: 0.0,
                y: 0.0,
                w: 400.0,
                h: 40.0,
            },
            cmds: vec![
                PaintCmd::Fill {
                    rect: PaintRect {
                        x: 0.0,
                        y: 0.0,
                        w: 80.0,
                        h: 24.0,
                    },
                    color: [0x37, 0x3b, 0x41, 0xff],
                },
                PaintCmd::Text {
                    rect: PaintRect {
                        x: 4.0,
                        y: 4.0,
                        w: 72.0,
                        h: 16.0,
                    },
                    clip: PaintRect {
                        x: 4.0,
                        y: 4.0,
                        w: 72.0,
                        h: 16.0,
                    },
                    text: "src".into(),
                    color: [0xc5, 0xc8, 0xc6, 0xff],
                },
            ],
        };
        assert!(matches!(
            &frame.cmds[0],
            PaintCmd::Fill { color, .. } if *color == [0x37, 0x3b, 0x41, 0xff]
        ));
        match &frame.cmds[1] {
            PaintCmd::Text { text, .. } => assert_eq!(text, "src"),
            other => panic!("{other:?}"),
        }
        assert!(frame.strip.contains(10.0, 10.0));
        assert!(!frame.strip.contains(401.0, 10.0));
        let clipped = frame.strip.intersect(PaintRect {
            x: 390.0,
            y: 0.0,
            w: 40.0,
            h: 10.0,
        });
        assert_eq!(
            clipped,
            Some(PaintRect {
                x: 390.0,
                y: 0.0,
                w: 10.0,
                h: 10.0
            })
        );
    }
}
