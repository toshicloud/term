//! Dynamic horizontal tab stops (HTS / TBC / CHT / CBT).

/// Default spacing between tab stops.
const DEFAULT_INTERVAL: u16 = 8;

/// Per-column tab stops. A fresh table has a stop every 8 columns (8, 16, ...).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tabstops {
    stops: Vec<bool>,
}

fn default_stop(col: usize) -> bool {
    col > 0 && col.is_multiple_of(usize::from(DEFAULT_INTERVAL))
}

impl Tabstops {
    /// Creates a table for `cols` columns with the default stops.
    pub fn new(cols: u16) -> Self {
        let mut t = Self { stops: Vec::new() };
        t.reset(cols);
        t
    }

    /// Number of columns covered.
    pub fn cols(&self) -> u16 {
        self.stops.len() as u16
    }

    /// Restores the default stops for `cols` columns.
    pub fn reset(&mut self, cols: u16) {
        let cols = usize::from(cols.max(1));
        self.stops.clear();
        self.stops.extend((0..cols).map(default_stop));
    }

    /// Resizes to `new_cols`, keeping existing stops below `min(old, new)` and
    /// adding default stops for newly grown columns.
    pub fn resize(&mut self, new_cols: u16) {
        let new = usize::from(new_cols.max(1));
        let old = self.stops.len();
        if new <= old {
            self.stops.truncate(new);
        } else {
            self.stops.extend((old..new).map(default_stop));
        }
    }

    /// Whether `col` has a stop.
    pub fn is_set(&self, col: u16) -> bool {
        self.stops.get(usize::from(col)).copied().unwrap_or(false)
    }

    /// HTS: sets a stop at `col` (ignored when out of range).
    pub fn set(&mut self, col: u16) {
        if let Some(s) = self.stops.get_mut(usize::from(col)) {
            *s = true;
        }
    }

    /// TBC 0: clears the stop at `col`.
    pub fn clear(&mut self, col: u16) {
        if let Some(s) = self.stops.get_mut(usize::from(col)) {
            *s = false;
        }
    }

    /// TBC 3: clears every stop.
    pub fn clear_all(&mut self) {
        self.stops.fill(false);
    }

    /// Column after advancing `count` stops from `col`, clamped to `cols - 1`.
    pub fn next(&self, col: u16, count: u16) -> u16 {
        let last = self.stops.len().saturating_sub(1);
        let mut c = usize::from(col).min(last);
        for _ in 0..count {
            match (c + 1..=last).find(|&i| self.stops[i]) {
                Some(i) => c = i,
                None => {
                    c = last;
                    break;
                }
            }
        }
        c as u16
    }

    /// Column after moving back `count` stops from `col`, clamped to `0`.
    pub fn prev(&self, col: u16, count: u16) -> u16 {
        let mut c = usize::from(col).min(self.stops.len().saturating_sub(1));
        for _ in 0..count {
            match (0..c).rev().find(|&i| self.stops[i]) {
                Some(i) => c = i,
                None => {
                    c = 0;
                    break;
                }
            }
        }
        c as u16
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_every_eight_columns() {
        let t = Tabstops::new(30);
        let set: Vec<u16> = (0..30).filter(|&c| t.is_set(c)).collect();
        assert_eq!(set, [8, 16, 24]);
        assert!(!t.is_set(0));
    }

    #[test]
    fn next_and_prev_walk_stops_and_clamp() {
        let t = Tabstops::new(20);
        assert_eq!(t.next(0, 1), 8);
        assert_eq!(t.next(8, 1), 16);
        assert_eq!(t.next(16, 1), 19);
        assert_eq!(t.next(0, 2), 16);
        assert_eq!(t.next(0, 9), 19);
        assert_eq!(t.prev(19, 1), 16);
        assert_eq!(t.prev(16, 1), 8);
        assert_eq!(t.prev(5, 1), 0);
        assert_eq!(t.prev(19, 5), 0);
        assert_eq!(t.next(5, 0), 5);
    }

    #[test]
    fn set_clear_and_clear_all() {
        let mut t = Tabstops::new(20);
        t.set(3);
        assert_eq!(t.next(0, 1), 3);
        t.clear(3);
        assert_eq!(t.next(0, 1), 8);
        t.clear(8);
        assert_eq!(t.next(0, 1), 16);
        t.clear_all();
        assert_eq!(t.next(0, 1), 19);
        assert_eq!(t.prev(19, 1), 0);
        t.set(100); // out of range: ignored
        assert_eq!(t.cols(), 20);
    }

    #[test]
    fn resize_preserves_and_populates_defaults() {
        let mut t = Tabstops::new(10);
        t.clear(8);
        t.set(4);
        t.resize(20);
        assert!(t.is_set(4));
        assert!(!t.is_set(8), "cleared stop below old width stays cleared");
        assert!(t.is_set(16));
        t.resize(5);
        assert_eq!(t.cols(), 5);
        assert!(t.is_set(4));
        t.resize(12);
        assert!(t.is_set(8), "regrown columns get default stops");
    }

    #[test]
    fn reset_restores_defaults() {
        let mut t = Tabstops::new(20);
        t.clear_all();
        t.reset(20);
        assert_eq!(t, Tabstops::new(20));
    }

    #[test]
    fn zero_width_is_treated_as_one_column() {
        let t = Tabstops::new(0);
        assert_eq!(t.cols(), 1);
        assert_eq!(t.next(0, 3), 0);
        assert_eq!(t.prev(0, 3), 0);
    }
}
