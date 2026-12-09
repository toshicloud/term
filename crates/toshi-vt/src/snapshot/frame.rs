//! Visible viewport and chrome metadata handed to the renderer.

use super::blocks::CommandBlockView;
use super::cell::{GraphemeCell, UnderlineColor};
use super::chrome::{ScrollbarUi, SearchSpan, SearchUi, TabInfo};
use super::image::InlineImage;
use super::selection::{HoveredLink, HyperlinkSpan, PaneProgress, SelectionRange};
use crate::cell::Cell;
use crate::cell::CursorState;
#[cfg(feature = "workspace-ui")]
use crate::layout::PaneSnapshot;
#[cfg(feature = "workspace-ui")]
use crate::paint::PaintFrame;
use std::sync::Arc;

/// Visible viewport + chrome metadata. Not the full scrollback.
#[derive(Clone, Debug)]
pub struct FrameSnapshot {
    /// Redraw generation of the frame.
    pub generation: u64,
    /// Identifier of the tab shown.
    pub tab_id: u32,
    /// Grid width in columns.
    pub cols: u16,
    /// Grid height in rows.
    pub rows: u16,
    /// Cursor state.
    pub cursor: CursorState,
    /// Visible cells in row-major order.
    pub cells: Vec<Cell>,
    /// Multi-codepoint grapheme text for individual cells.
    pub graphemes: Vec<GraphemeCell>,
    /// Sparse explicit underline colors. Missing cells follow painted fg.
    pub underline_colors: Vec<UnderlineColor>,
    /// Soft-wrap flag for each visible row.
    pub wrapped_rows: Vec<bool>,
    /// Search match highlights.
    pub search_spans: Vec<SearchSpan>,
    /// Application color overrides, if any.
    pub colors: Option<Arc<crate::ColorOverrides>>,
    /// IME composition to show, if any.
    pub preedit: Option<crate::Preedit>,
    /// Window or tab title.
    pub title: String,
    /// Tabs shown in the chrome.
    pub tabs: Vec<TabInfo>,
    /// Number of rows of scrollback history.
    pub scrollback_len: u32,
    /// Rows the view is scrolled back from the live bottom.
    pub scroll_offset: u32,
    /// Whether the alternate screen is active.
    pub alt_screen: bool,
    /// All panes in the active workspace. Empty means “use the flat fields”.
    #[cfg(feature = "workspace-ui")]
    pub panes: Vec<PaneSnapshot>,
    /// Search interface state.
    pub search: SearchUi,
    /// Scrollbar state.
    pub scrollbar: ScrollbarUi,
    /// Inline images to draw.
    pub images: Vec<InlineImage>,
    /// Working directory of the focused terminal.
    pub cwd: String,
    /// Left status line text.
    pub status_left: String,
    /// Right status line text.
    pub status_right: String,
    /// Selected range, if any.
    pub selection: Option<SelectionRange>,
    /// PNG background image bytes, if configured.
    pub background_png: Option<Vec<u8>>,
    /// Whether the frame belongs to the quick terminal.
    pub quick_terminal: bool,
    /// Generic owned overlay (Fill/Text). Renderers execute cmds only.
    #[cfg(feature = "workspace-ui")]
    pub overlay: Option<PaintFrame>,
    /// Second generic overlay for a frontend-owned search bar (different strip).
    #[cfg(feature = "workspace-ui")]
    pub search_overlay: Option<PaintFrame>,
    /// Generic owned overlay after terminal/image bands and before search.
    /// Renderers execute cmds only; they must not interpret block identity.
    /// Empty default.
    #[cfg(feature = "workspace-ui")]
    pub content_overlay: Option<PaintFrame>,
    /// Generic owned overlay after content/search. Default None.
    /// Renderers execute cmds only; they must not interpret palette identity.
    #[cfg(feature = "workspace-ui")]
    pub palette_overlay: Option<PaintFrame>,
    /// Skip the status-line search prompt when a frontend paints its own bar.
    /// Match highlights (`search_spans`) are unchanged.
    pub suppress_legacy_search_status: bool,
    /// Finished command blocks clipped to these cells. Empty default.
    pub block_views: Vec<CommandBlockView>,
    /// Frozen/presented OSC 133 C-without-D. `None` is unknown.
    /// Recheck the live `Scrollback::command_running` before Rerun.
    pub command_running: Option<bool>,
    /// Application-reported progress (OSC 9;4). `None` is no progress.
    pub progress: Option<PaneProgress>,
    /// OSC 8 hyperlink spans in the viewport. Empty default.
    pub hyperlinks: Vec<HyperlinkSpan>,
    /// Link currently hovered by the pointer, if any.
    pub hovered_link: Option<HoveredLink>,
    /// Active Kitty keyboard protocol flags of the focused terminal.
    pub kitty_keyboard: u8,
}

impl FrameSnapshot {
    /// A blank frame of the given grid size.
    pub fn empty(cols: u16, rows: u16) -> Self {
        let n = cols as usize * rows as usize;
        Self {
            generation: 0,
            tab_id: 0,
            cols,
            rows,
            cursor: CursorState::default(),
            cells: vec![Cell::EMPTY; n],
            graphemes: Vec::new(),
            underline_colors: Vec::new(),
            wrapped_rows: vec![false; rows as usize],
            search_spans: Vec::new(),
            colors: None,
            preedit: None,
            title: String::new(),
            tabs: Vec::new(),
            scrollback_len: 0,
            scroll_offset: 0,
            alt_screen: false,
            #[cfg(feature = "workspace-ui")]
            panes: Vec::new(),
            search: SearchUi::default(),
            scrollbar: ScrollbarUi::default(),
            images: Vec::new(),
            cwd: String::new(),
            status_left: String::new(),
            status_right: String::new(),
            selection: None,
            background_png: None,
            quick_terminal: false,
            #[cfg(feature = "workspace-ui")]
            overlay: None,
            #[cfg(feature = "workspace-ui")]
            search_overlay: None,
            #[cfg(feature = "workspace-ui")]
            content_overlay: None,
            #[cfg(feature = "workspace-ui")]
            palette_overlay: None,
            suppress_legacy_search_status: false,
            block_views: Vec::new(),
            command_running: None,
            progress: None,
            hyperlinks: Vec::new(),
            hovered_link: None,
            kitty_keyboard: 0,
        }
    }

    /// Cell at (`col`, `row`), or [`Cell::EMPTY`] if out of range.
    #[inline]
    pub fn cell(&self, col: u16, row: u16) -> Cell {
        let i = row as usize * self.cols as usize + col as usize;
        self.cells.get(i).copied().unwrap_or(Cell::EMPTY)
    }
}
