//! Chrome-facing summaries: tabs, search UI, and the scrollbar thumb.

/// Tab summary for chrome rendering.
#[derive(Clone, Debug)]
pub struct TabInfo {
    /// Tab identifier.
    pub id: u32,
    /// Tab title.
    pub title: String,
    /// Whether this is the active tab.
    pub active: bool,
    /// Whether the tab is busy.
    pub busy: bool,
}

/// State of the search interface.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SearchUi {
    /// Whether search is open.
    pub active: bool,
    /// Search query.
    pub query: String,
    /// Number of matches.
    pub hits: u32,
    /// Index of the current match.
    pub current: u32,
}

/// Highlighted search match on one viewport row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SearchSpan {
    /// Viewport row.
    pub row: u16,
    /// First highlighted column.
    pub start_col: u16,
    /// Column just past the highlight.
    pub end_col: u16,
    /// Whether this is the current match.
    pub current: bool,
}

/// Scrollbar thumb state.
#[derive(Clone, Copy, Debug, Default)]
pub struct ScrollbarUi {
    /// Whether the scrollbar is shown.
    pub visible: bool,
    /// Thumb position.
    pub thumb_y: f32,
    /// Thumb height.
    pub thumb_h: f32,
}
