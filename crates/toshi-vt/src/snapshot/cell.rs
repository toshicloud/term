//! Sparse full-grapheme text and the per-cell underline-color sidecar.

use std::sync::Arc;

/// Sparse full grapheme text. ASCII and single-scalar cells stay in `Cell`.
/// Immutable text is shared by a grid and its snapshots until overwritten.
#[derive(Clone, Debug)]
pub struct GraphemeCell {
    /// Column of the cell.
    pub col: u16,
    /// Row of the cell.
    pub row: u16,
    /// Full grapheme cluster shown in the cell.
    pub text: Arc<str>,
}

/// Sparse per-cell underline color, independent of underline style.
/// Missing entries are Ghostty `.none` (paint follows fg; `colorToId` → 0).
/// Stored `Rgb` is still raw: `from_ansi` = palette, `Rgb::new` = rgb.
/// Entries stay while SGR 24 turns underline off (Kitty placement id).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UnderlineColor {
    /// Column of the cell.
    pub col: u16,
    /// Row of the cell.
    pub row: u16,
    /// Underline color.
    pub color: crate::Rgb,
}

/// Look up a sparse underline-color sidecar.
///
/// Writers emit row-major `(row, col)` — viewport rows in order, then each
/// row's column-sorted map. That is already how snapshot writers fill the
/// vec; this lookup binary-searches that key (O(log n) per cell, not a
/// full-sidecar scan). Unsorted input is not required and may miss.
#[inline]
pub fn underline_color_at(entries: &[UnderlineColor], col: u16, row: u16) -> Option<crate::Rgb> {
    entries
        .binary_search_by_key(&(row, col), |e| (e.row, e.col))
        .ok()
        .map(|i| entries[i].color)
}

/// Ghostty `colorToId(underline_color)`: missing/none → 0, else [`crate::Rgb::color_to_id`].
#[inline]
pub fn underline_color_to_id(color: Option<crate::Rgb>) -> u32 {
    color.map(crate::Rgb::color_to_id).unwrap_or(0)
}
