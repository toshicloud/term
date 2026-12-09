//! One parsed history row for import/export peers.

/// One physical row of parsed primary-buffer history.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoryLine {
    /// Row text.
    pub text: String,
    /// Whether the row soft-wraps into the next one.
    pub wrapped: bool,
}

/// Upper bounds for one inert history import.
pub const MAX_IMPORT_HISTORY_ROWS: usize = 500;

/// Maximum total bytes of text in one history import.
pub const MAX_IMPORT_HISTORY_BYTES: usize = 64 * 1024; // original UTF-8 text, summed over rows

/// Outcome of a history import.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum HistoryImport {
    /// This scrollback implementation has no import seam. Nothing changed.
    Unsupported,
    /// Validation failed. Nothing changed.
    Rejected(HistoryImportRejection),
    /// The rows are now primary scrollback history.
    Imported(HistoryImportReport),
}

/// Reason a history import was refused.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum HistoryImportRejection {
    /// Primary history, reflow tail or screen not empty, or alternate screen active.
    NotFresh,
    /// Saved width outside 1..=500.
    WidthOutOfRange {
        /// Width recorded with the saved history.
        saved_cols: u16,
    },
    /// Saved width differs from the fresh grid's width.
    WidthMismatch {
        /// Width recorded with the saved history.
        saved_cols: u16,
        /// Width of the receiving grid.
        grid_cols: u16,
    },
    /// More rows were offered than allowed.
    TooManyRows {
        /// Number of rows offered.
        rows: usize,
        /// Maximum rows allowed.
        max: usize,
    },
    /// More text was offered than allowed.
    TooManyBytes {
        /// Number of text bytes offered.
        bytes: usize,
        /// Maximum bytes allowed.
        max: usize,
    },
    /// Row `index` (0-based, oldest first) needs more than `saved_cols` cells
    /// after sanitization.
    RowTooWide {
        /// Index of the offending row.
        index: usize,
        /// Width of that row in cells.
        width: usize,
        /// Width recorded with the saved history.
        saved_cols: u16,
    },
    /// Row `index` contains a grapheme the cell model cannot hold as written
    /// (a zero-width grapheme with no base, such as a leading combining mark).
    /// Added in 105ar.
    UnrepresentableRow {
        /// Index of the offending row.
        index: usize,
    },
}

/// Summary of a completed history import.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoryImportReport {
    /// Rows now in history (the newest input rows).
    pub rows_kept: usize,
    /// Oldest input rows not kept because of the configured history capacity.
    pub rows_dropped_oldest: usize,
    /// At least one C0, DEL or C1 control was replaced with U+FFFD.
    pub sanitized: bool,
}

/// Bounded primary-buffer read, oldest-of-window first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TailLines {
    /// Number of lines available.
    pub total_lines: usize,
    /// Returned lines.
    pub lines: Vec<HistoryLine>,
    /// Whether the result was cut short.
    pub truncated: bool,
}
