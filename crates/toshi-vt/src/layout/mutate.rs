use super::PaneTree;

impl PaneTree {
    /// Swap the tile holding `pane_id` with the next (or previous) tile in
    /// depth-first order, wrapping around. A tile is a leaf or a whole stack;
    /// the tiles exchange their contents and the split shape and ratios stay.
    ///
    /// Returns `false` with the tree unchanged when fewer than two tiles are
    /// tiled, when `pane_id` is not in the tiled portion (a float is refused),
    /// or when the tree is malformed.
    pub fn swap_pane(&mut self, pane_id: u32, next: bool) -> bool {
        self.try_mutate(|t| {
            let tiled = match t {
                Self::Layers { tiled, .. } => match tiled.as_deref_mut() {
                    Some(tiled) => tiled,
                    None => return false,
                },
                other => other,
            };
            let mut tiles = tiled.take_tiles();
            let n = tiles.len();
            let Some(at) = tiles.iter().position(|tile| tile.contains(pane_id)) else {
                tiled.put_tiles(&mut tiles.into_iter());
                return false;
            };
            if n < 2 {
                tiled.put_tiles(&mut tiles.into_iter());
                return false;
            }
            let other = if next { (at + 1) % n } else { (at + n - 1) % n };
            tiles.swap(at, other);
            tiled.put_tiles(&mut tiles.into_iter());
            true
        })
    }

    /// Rotate every tile's contents one step forward (clockwise) in depth-first
    /// order: the last tile moves to the first slot. A tile is a leaf or a
    /// whole stack. Returns `false` with the tree unchanged when fewer than two
    /// tiles are tiled or the tree is malformed. Floats are not moved.
    pub fn rotate_leaves(&mut self) -> bool {
        self.try_mutate(|t| {
            let tiled = match t {
                Self::Layers { tiled, .. } => match tiled.as_deref_mut() {
                    Some(tiled) => tiled,
                    None => return false,
                },
                other => other,
            };
            let mut tiles = tiled.take_tiles();
            let rotated = tiles.len() >= 2;
            if rotated {
                tiles.rotate_right(1);
            }
            tiled.put_tiles(&mut tiles.into_iter());
            rotated
        })
    }

    /// Recursively set every split ratio to `first_tiles / total_tiles`, so
    /// every tile gets an equal share along each axis. Returns `true` when any
    /// ratio changed. Applies to the tiled portion of a [`Self::Layers`] root.
    pub fn equalize(&mut self) -> bool {
        self.try_mutate(|t| match t {
            Self::Layers { tiled, .. } => tiled.as_deref_mut().is_some_and(Self::equalize_inner),
            other => other.equalize_inner(),
        })
    }

    fn equalize_inner(&mut self) -> bool {
        match self {
            Self::Split {
                ratio,
                first,
                second,
                ..
            } => {
                let first_n = first.tile_count();
                let total = first_n + second.tile_count();
                let want = first_n as f32 / total as f32;
                let mut changed = (*ratio - want).abs() > f32::EPSILON;
                *ratio = want;
                changed |= first.equalize_inner();
                changed |= second.equalize_inner();
                changed
            }
            _ => false,
        }
    }

    /// Number of tiles (leaves and whole stacks) in a classic subtree.
    fn tile_count(&self) -> usize {
        match self {
            Self::Leaf { .. } | Self::Stack { .. } => 1,
            Self::Split { first, second, .. } => first.tile_count() + second.tile_count(),
            Self::Layers { .. } => 0,
        }
    }

    /// Move every tile (leaf or stack) out in depth-first order, leaving
    /// placeholder leaves; [`Self::put_tiles`] must follow.
    fn take_tiles(&mut self) -> Vec<Self> {
        let mut out = Vec::new();
        self.take_tiles_into(&mut out);
        out
    }

    fn take_tiles_into(&mut self, out: &mut Vec<Self>) {
        match self {
            Self::Leaf { .. } | Self::Stack { .. } => {
                out.push(std::mem::replace(self, Self::Leaf { session: 0 }));
            }
            Self::Split { first, second, .. } => {
                first.take_tiles_into(out);
                second.take_tiles_into(out);
            }
            Self::Layers { .. } => {}
        }
    }

    fn put_tiles(&mut self, tiles: &mut impl Iterator<Item = Self>) {
        match self {
            Self::Leaf { .. } | Self::Stack { .. } => {
                if let Some(tile) = tiles.next() {
                    *self = tile;
                }
            }
            Self::Split { first, second, .. } => {
                first.put_tiles(tiles);
                second.put_tiles(tiles);
            }
            Self::Layers { .. } => {}
        }
    }

    /// Drop a [`Self::Layers`] wrapper once its floating list is empty, so a
    /// successful mutation never leaves a redundant layer.
    pub(super) fn normalize(&mut self) {
        let tiled = match self {
            Self::Layers { tiled, floating } if floating.is_empty() => tiled.take(),
            _ => None,
        };
        if let Some(tiled) = tiled {
            *self = *tiled;
        }
    }
}
