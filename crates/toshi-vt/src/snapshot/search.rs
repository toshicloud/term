//! Search matches in retained history.

/// A search match in retained history.
#[derive(Clone, Copy, Debug, Default)]
pub struct SearchHit {
    /// Row where the match starts.
    pub abs_row: u32,
    /// Column where the match starts.
    pub col: u16,
    /// Exclusive end, in terminal cells; may cross soft-wrapped rows.
    pub end_row: u32,
    /// Exclusive end column on `end_row`.
    pub end_col: u16,
}

/// One retained row, exported for matching.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct SearchRow {
    /// Stable global row id (monotonic and never reused).
    pub global: u64,
    /// The row's text, unchanged (never lowercased or altered).
    pub text: String,
    /// Column of each byte of `text`; `len = text.len() + 1`; the last entry
    /// is the column after the last cell.
    pub cols: Vec<u16>,
    /// The row is soft-wrapped into the next row.
    pub wrapped: bool,
}

/// Rows for a background search plus the scrollback's current bounds.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct SearchRows {
    /// Oldest retained row.
    pub first_global: u64,
    /// First row of the live screen (mutable); rows before it are history.
    pub screen_global: u64,
    /// One past the newest row.
    pub end_global: u64,
    /// The exported rows.
    pub rows: Vec<SearchRow>,
}

impl SearchRows {
    /// The front-relative row (the numbering of [`SearchHit::abs_row`]) of a
    /// `global` id inside `[first_global, end_global)`; `None` once the row is
    /// evicted or past the newest row.
    pub fn abs_row(&self, global: u64) -> Option<u32> {
        if global >= self.first_global && global < self.end_global {
            Some((global - self.first_global) as u32)
        } else {
            None
        }
    }
}
