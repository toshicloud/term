//! Split trees. Chrome tabs are workspaces; each workspace is a binary tree
//! of panes that share one process (PTY sessions, row pool, glyph atlas).

use crate::Cell;
use crate::cell::CursorState;
use crate::snapshot::{CommandBlockView, InlineImage, UnderlineColor};

/// Orientation of a pane split.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SplitDir {
    /// Top / bottom stacked panes.
    Horizontal,
    /// Left / right side-by-side panes.
    Vertical,
}

/// Position and size of a pane in grid cells.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PaneRect {
    /// Leftmost column.
    pub x: u16,
    /// Topmost row.
    pub y: u16,
    /// Width in columns.
    pub cols: u16,
    /// Height in rows.
    pub rows: u16,
}

impl PaneRect {
    /// Whether the cell at (`col`, `row`) lies inside the rectangle.
    pub fn contains(self, col: u16, row: u16) -> bool {
        col >= self.x
            && row >= self.y
            && col < self.x.saturating_add(self.cols)
            && row < self.y.saturating_add(self.rows)
    }

    /// Project this desired rectangle into a zero-origin `cols` x `rows` grid.
    ///
    /// Keeps as much of the desired size as fits, then moves the origin left
    /// or up just enough to keep the rectangle entirely inside the grid.
    /// Returns `None` when a desired or grid dimension is zero, so an invalid
    /// desired size never turns into a valid one.
    ///
    /// Callers keep the original desired rectangle and project it again after
    /// a resize, so a larger grid restores the original placement. This does
    /// not check membership or change any grid, PTY, service or renderer.
    pub fn fit_within(self, cols: u16, rows: u16) -> Option<Self> {
        if self.cols == 0 || self.rows == 0 || cols == 0 || rows == 0 {
            return None;
        }
        let fit_cols = self.cols.min(cols);
        let fit_rows = self.rows.min(rows);
        Some(Self {
            x: self.x.min(cols - fit_cols),
            y: self.y.min(rows - fit_rows),
            cols: fit_cols,
            rows: fit_rows,
        })
    }
}

/// One floating pane in a root [`PaneTree::Layers`]: a single session and its
/// desired placement.
///
/// `rect` is the placement the owner asked for, not a projected one. Read
/// paths such as [`PaneTree::layout`] fit it into the current area without
/// overwriting it, so a later larger area restores the original placement.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FloatingPane {
    /// Session shown in the floating pane.
    pub session: u32,
    /// Placement of the pane.
    pub rect: PaneRect,
}

/// Layout tree of the panes in a tab.
#[derive(Clone, Debug)]
pub enum PaneTree {
    /// A single pane.
    Leaf {
        /// Session shown in the pane.
        session: u32,
    },
    /// A retained stack: every member keeps its process, history and launch
    /// recipe, and all members share the tile rectangle. Only `active` is
    /// visible; members are ordered pane IDs, at least two, unique in the
    /// whole tree, and `active` is one of them.
    Stack {
        /// Session currently shown by the stack.
        active: u32,
        /// All sessions in the stack.
        members: Vec<u32>,
    },
    /// Two subtrees sharing a rectangle.
    Split {
        /// Orientation of the split.
        dir: SplitDir,
        /// Fraction of space given to `first` (0.05–0.95).
        ratio: f32,
        /// First (left or top) subtree.
        first: Box<PaneTree>,
        /// Second (right or bottom) subtree.
        second: Box<PaneTree>,
    },
    /// Root-only floating layer over an optional classic workspace.
    ///
    /// `tiled` is the classic Leaf/Split/Stack tree (or `None` when every
    /// retained pane floats). `floating` is nonempty, ordered back to front,
    /// one single pane per entry; the top-most pane is last. Every pane ID
    /// occurs exactly once across both portions. Nested `Layers` is invalid:
    /// this variant is only valid at the root of a tree.
    Layers {
        /// Tiled tree underneath the floats, if any.
        tiled: Option<Box<PaneTree>>,
        /// Floating panes above the tiled layer.
        floating: Vec<FloatingPane>,
    },
}

/// Renderable state of one pane.
#[derive(Clone, Debug)]
pub struct PaneSnapshot {
    /// Pane identifier.
    pub id: u32,
    /// Placement of the pane in the window grid.
    pub rect: PaneRect,
    /// Grid width in columns.
    pub cols: u16,
    /// Grid height in rows.
    pub rows: u16,
    /// Visible cells in row-major order.
    pub cells: Vec<Cell>,
    /// Multi-codepoint grapheme text for individual cells.
    pub graphemes: Vec<crate::GraphemeCell>,
    /// Explicit underline colors for individual cells.
    pub underline_colors: Vec<UnderlineColor>,
    /// Soft-wrap flag for each visible row.
    pub wrapped_rows: Vec<bool>,
    /// Selected range, if any.
    pub selection: Option<crate::SelectionRange>,
    /// Search match highlights.
    pub search_spans: Vec<crate::SearchSpan>,
    /// Application color overrides, if any.
    pub colors: Option<std::sync::Arc<crate::ColorOverrides>>,
    /// IME composition shown in this pane, if any.
    pub preedit: Option<crate::Preedit>,
    /// Cursor state.
    pub cursor: CursorState,
    /// Whether the pane has focus.
    pub focused: bool,
    /// Rows the view is scrolled back from the live bottom.
    pub scroll_offset: u32,
    /// Number of rows of scrollback history.
    pub scrollback_len: u32,
    /// Pane title.
    pub title: String,
    /// Whether the alternate screen is active.
    pub alt_screen: bool,
    /// Inline images visible in the pane.
    pub images: Vec<InlineImage>,
    /// Finished command blocks clipped to this pane's cells. Empty default.
    pub block_views: Vec<CommandBlockView>,
    /// This pane's presented OSC 133 C-without-D. `None` is unknown.
    pub command_running: Option<bool>,
    /// Application-reported progress (OSC 9;4). `None` is no progress.
    pub progress: Option<crate::PaneProgress>,
    /// OSC 8 hyperlink spans in this pane's viewport. Empty default.
    pub hyperlinks: Vec<crate::HyperlinkSpan>,
    /// Link currently hovered in this pane, if any.
    pub hovered_link: Option<crate::HoveredLink>,
    /// Active Kitty keyboard protocol flags of this pane.
    pub kitty_keyboard: u8,
}

/// Direction of a focus movement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FocusDir {
    /// Toward the left.
    Left,
    /// Toward the right.
    Right,
    /// Upward.
    Up,
    /// Downward.
    Down,
}

impl FocusDir {
    /// Split orientation to traverse and whether to move toward its second side.
    pub fn split_toward(self) -> (SplitDir, bool) {
        match self {
            Self::Left => (SplitDir::Vertical, false),
            Self::Right => (SplitDir::Vertical, true),
            Self::Up => (SplitDir::Horizontal, false),
            Self::Down => (SplitDir::Horizontal, true),
        }
    }
}

mod geometry;
mod mutate;
mod stack;
mod tree;
mod validate;

#[cfg(test)]
mod tests;
