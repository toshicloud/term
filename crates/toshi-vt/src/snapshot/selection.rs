//! Selection ranges, cursor position and progress metadata.

/// Selected range in viewport cells.
#[derive(Clone, Copy, Debug, Default)]
pub struct SelectionRange {
    /// Column where the selection starts.
    pub start_col: u16,
    /// Row where the selection starts.
    pub start_row: u16,
    /// Column where the selection ends.
    pub end_col: u16,
    /// Row where the selection ends.
    pub end_row: u16,
}

/// Absolute physical row in retained terminal text, plus a cell column.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GridPosition {
    /// Row counted from the oldest retained history row.
    pub row: u32,
    /// Column.
    pub col: u16,
}

/// Progress reporting state set by OSC 9;4.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ProgressState {
    /// No progress is shown.
    #[default]
    Clear,
    /// Normal progress with a percentage.
    Normal,
    /// Error progress.
    Error,
    /// Progress of unknown extent.
    Indeterminate,
    /// Paused progress.
    Paused,
}

/// Pane progress reported by the application (OSC 9;4).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct PaneProgress {
    /// Progress state.
    pub state: ProgressState,
    /// Completion percentage (0-100), when the state carries one.
    pub percent: Option<u8>,
}

/// An OSC 8 hyperlink span in the published viewport.
///
/// `start_col..end_col` is half-open (`start_col < end_col`); `row` is a
/// viewport row index (`0..rows`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HyperlinkSpan {
    /// Viewport row.
    pub row: u16,
    /// First column of the span.
    pub start_col: u16,
    /// Exclusive end column of the span.
    pub end_col: u16,
    /// Link target.
    pub uri: String,
    /// OSC 8 `id` parameter; spans sharing an id form one link.
    pub id: Option<String>,
}

/// The link currently hovered. Every span is highlighted together.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct HoveredLink {
    /// `(row, start_col, end_col)` spans, `end_col` exclusive.
    pub spans: Vec<(u16, u16, u16)>,
}
