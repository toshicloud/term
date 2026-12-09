//! Per-row dirty tracking for a grid of a fixed number of rows.
//!
//! The grid marks rows as it mutates them; a consumer calls
//! [`DirtyTracker::take`] to learn which rows changed since its previous
//! `take`, then repaints only those.

/// Which rows changed since the previous take.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum DirtyRows {
    /// Nothing changed.
    Clean,
    /// Exactly these rows changed, ascending and without duplicates.
    Rows(Vec<u16>),
    /// Everything changed (resize, scroll, screen switch): repaint it all.
    Full,
}

/// Result of taking the dirty state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DirtyState {
    /// Tracker generation after the take. It increases by one for every take
    /// that reports a change, so equal generations mean equal content.
    pub generation: u64,
    /// The rows that changed.
    pub rows: DirtyRows,
}

/// Tracks which rows changed since the last take.
#[derive(Clone, Debug)]
pub(crate) struct DirtyTracker {
    rows: Vec<bool>,
    full: bool,
    generation: u64,
    dirty_since_take: bool,
}

impl DirtyTracker {
    /// A clean tracker for `row_count` rows.
    pub(crate) fn new(row_count: u16) -> Self {
        Self {
            rows: vec![false; usize::from(row_count)],
            full: false,
            generation: 0,
            dirty_since_take: false,
        }
    }

    /// Change the row count. A resize repaints everything, so it marks full.
    pub(crate) fn resize(&mut self, row_count: u16) {
        let n = usize::from(row_count);
        if n == self.rows.len() {
            return;
        }
        self.rows.clear();
        self.rows.resize(n, false);
        self.mark_full();
    }

    /// Reset for `row_count` rows after a full terminal reset (RIS). The
    /// generation is monotonic, so it is kept; everything is marked dirty.
    pub(crate) fn reset_preserving_generation(&mut self, row_count: u16) {
        self.rows.clear();
        self.rows.resize(usize::from(row_count), false);
        self.full = false;
        self.mark_full();
    }

    /// Mark one row dirty. Out-of-range rows are ignored.
    pub(crate) fn mark_row(&mut self, row: u16) {
        if self.full {
            return;
        }
        if let Some(slot) = self.rows.get_mut(usize::from(row)) {
            *slot = true;
            self.dirty_since_take = true;
        }
    }

    /// Mark rows `start..end_exclusive` dirty, clamped to the row count.
    pub(crate) fn mark_range(&mut self, start: u16, end_exclusive: u16) {
        if self.full {
            return;
        }
        let end = usize::from(end_exclusive).min(self.rows.len());
        let start = usize::from(start);
        if start >= end {
            return;
        }
        self.rows[start..end].fill(true);
        self.dirty_since_take = true;
    }

    /// Mark every row dirty.
    pub(crate) fn mark_full(&mut self) {
        self.full = true;
        self.dirty_since_take = true;
    }

    /// Whether anything changed since the last take.
    pub(crate) fn is_dirty(&self) -> bool {
        self.dirty_since_take
    }

    /// Generation as of the last take.
    pub(crate) fn generation(&self) -> u64 {
        self.generation
    }

    /// Report and clear the changes. A clean tracker keeps its generation.
    pub(crate) fn take(&mut self) -> DirtyState {
        if !self.dirty_since_take {
            return DirtyState {
                generation: self.generation,
                rows: DirtyRows::Clean,
            };
        }
        self.generation += 1;
        let rows = if self.full {
            DirtyRows::Full
        } else {
            DirtyRows::Rows(
                self.rows
                    .iter()
                    .enumerate()
                    .filter(|(_, dirty)| **dirty)
                    .map(|(row, _)| row as u16)
                    .collect(),
            )
        };
        self.rows.fill(false);
        self.full = false;
        self.dirty_since_take = false;
        DirtyState {
            generation: self.generation,
            rows,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_tracker_is_clean_and_take_keeps_generation() {
        let mut t = DirtyTracker::new(4);
        assert!(!t.is_dirty());
        assert_eq!(t.generation(), 0);
        assert_eq!(
            t.take(),
            DirtyState {
                generation: 0,
                rows: DirtyRows::Clean
            }
        );
        assert_eq!(t.generation(), 0);
    }

    #[test]
    fn rows_are_reported_ascending_and_deduplicated() {
        let mut t = DirtyTracker::new(6);
        t.mark_row(4);
        t.mark_row(1);
        t.mark_row(4);
        assert!(t.is_dirty());
        assert_eq!(
            t.take(),
            DirtyState {
                generation: 1,
                rows: DirtyRows::Rows(vec![1, 4])
            }
        );
        assert!(!t.is_dirty());
        assert_eq!(t.take().rows, DirtyRows::Clean);
        assert_eq!(t.generation(), 1);
    }

    #[test]
    fn ranges_are_half_open_and_clamped() {
        let mut t = DirtyTracker::new(5);
        t.mark_range(1, 3);
        assert_eq!(t.take().rows, DirtyRows::Rows(vec![1, 2]));
        t.mark_range(3, 99);
        assert_eq!(t.take().rows, DirtyRows::Rows(vec![3, 4]));
        // Empty, inverted and fully out-of-range ranges change nothing.
        t.mark_range(2, 2);
        t.mark_range(4, 1);
        t.mark_range(9, 12);
        t.mark_row(5);
        assert!(!t.is_dirty());
        assert_eq!(t.take().rows, DirtyRows::Clean);
    }

    #[test]
    fn full_wins_until_taken_then_resets() {
        let mut t = DirtyTracker::new(3);
        t.mark_row(0);
        t.mark_full();
        t.mark_row(2);
        assert_eq!(
            t.take(),
            DirtyState {
                generation: 1,
                rows: DirtyRows::Full
            }
        );
        t.mark_row(2);
        assert_eq!(
            t.take(),
            DirtyState {
                generation: 2,
                rows: DirtyRows::Rows(vec![2])
            }
        );
    }

    #[test]
    fn resize_marks_full_only_when_the_row_count_changes() {
        let mut t = DirtyTracker::new(3);
        t.resize(3);
        assert!(!t.is_dirty());
        t.resize(5);
        assert_eq!(t.take().rows, DirtyRows::Full);
        t.mark_row(4);
        assert_eq!(t.take().rows, DirtyRows::Rows(vec![4]));
        t.resize(2);
        assert_eq!(t.take().rows, DirtyRows::Full);
        t.mark_row(4);
        assert!(!t.is_dirty(), "row 4 no longer exists");
    }

    #[test]
    fn generation_increments_once_per_changed_take() {
        let mut t = DirtyTracker::new(2);
        for expected in 1..=3 {
            t.mark_row(0);
            t.mark_row(1);
            assert_eq!(t.take().generation, expected);
        }
        assert_eq!(t.take().generation, 3);
    }
}
