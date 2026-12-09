use super::*;

use super::frame::{clamp_col, clamp_row};

impl GraphicsStore {
    /// Pin `image`, resolving a relative `parent` to an absolute origin.
    pub(super) fn place(
        &mut self,
        mut image: InlineImage,
        parent: Option<ParentLink>,
        alt: bool,
    ) -> Result<InlineImage, &'static str> {
        let max = self.policy.max_placements;
        let placements = if alt {
            &mut self.alternate
        } else {
            &mut self.normal
        };
        if let Some(link) = parent {
            let (col, row) = parent_origin(placements, &link, image.id, image.placement_id)?;
            image.col = clamp_col(i64::from(col) + i64::from(link.h));
            image.row = clamp_row(i64::from(row) + i64::from(link.v));
        }
        if image.placement_id != 0 {
            placements.retain(|old| {
                old.image.id != image.id || old.image.placement_id != image.placement_id
            });
        }
        if placements.len() >= max {
            return Err("ENOSPC:placement limit");
        }
        placements.push(Placed {
            image: image.clone(),
            parent,
        });
        Ok(image)
    }

    pub(super) fn place_virtual(&mut self, placement: VirtualPlacement, alt: bool) -> bool {
        let max = self.policy.max_placements;
        let virtuals = if alt {
            &mut self.virtual_alternate
        } else {
            &mut self.virtual_normal
        };
        if placement.placement_id != 0 {
            virtuals
                .retain(|old| old.id != placement.id || old.placement_id != placement.placement_id);
        }
        if virtuals.len() >= max {
            return false;
        }
        virtuals.push(placement);
        true
    }

    /// Displayed frame of `id`: the current animation frame or the root image.
    pub(super) fn current_data(&self, id: u32) -> Option<Arc<ImageData>> {
        match self.animations.get(&id) {
            Some(animation) if animation.current > 0 => animation
                .frames
                .get(animation.current - 1)
                .map(|frame| frame.data.clone())
                .or_else(|| self.data.get(&id).cloned()),
            _ => self.data.get(&id).cloned(),
        }
    }

    /// Point every pinned placement of `id` at its displayed frame; `true`
    /// when the image has any placement.
    pub(super) fn refresh_placements(&mut self, id: u32) -> bool {
        let Some(data) = self.current_data(id) else {
            return false;
        };
        let mut visible = false;
        for placed in self.normal.iter_mut().chain(self.alternate.iter_mut()) {
            if placed.image.id == id {
                visible = true;
                placed.image.data = data.clone();
            }
        }
        visible
            || self
                .virtual_normal
                .iter()
                .chain(self.virtual_alternate.iter())
                .any(|v| v.id == id)
    }

    pub(super) fn drop_image(&mut self, id: u32) {
        if let Some(data) = self.data.remove(&id) {
            self.bytes = self.bytes.saturating_sub(data.bytes.len());
        }
        if let Some(animation) = self.animations.remove(&id) {
            self.bytes = self.bytes.saturating_sub(animation.bytes);
        }
    }
}

/// Parent lookup for relative placements: `Q=0` picks the first placement
/// of image `P`.
pub(super) struct ParentIndex {
    exact: HashMap<(u32, u32), usize>,
    first: HashMap<u32, usize>,
}

impl ParentIndex {
    pub(super) fn new(placements: &[Placed]) -> Self {
        let mut exact = HashMap::new();
        let mut first = HashMap::new();
        for (i, placed) in placements.iter().enumerate() {
            exact
                .entry((placed.image.id, placed.image.placement_id))
                .or_insert(i);
            first.entry(placed.image.id).or_insert(i);
        }
        Self { exact, first }
    }

    pub(super) fn find(&self, link: &ParentLink) -> Option<usize> {
        if link.placement == 0 {
            self.first.get(&link.id).copied()
        } else {
            self.exact.get(&(link.id, link.placement)).copied()
        }
    }

    /// Absolute origin of placement `idx`, following at most
    /// `MAX_PARENT_DEPTH` links; a cycle or overlong chain falls back to the
    /// stored origin, and a missing parent ends the walk at the last node.
    pub(super) fn resolve(&self, placements: &[Placed], idx: usize) -> (u16, i32) {
        let (mut dc, mut dr) = (0i64, 0i64);
        let mut cur = idx;
        for _ in 0..=MAX_PARENT_DEPTH {
            let placed = &placements[cur];
            let next = placed
                .parent
                .and_then(|link| Some((link, self.find(&link).filter(|&j| j != cur)?)));
            match next {
                Some((link, parent)) => {
                    dc += i64::from(link.h);
                    dr += i64::from(link.v);
                    cur = parent;
                }
                None => {
                    return (
                        clamp_col(i64::from(placed.image.col) + dc),
                        clamp_row(i64::from(placed.image.row) + dr),
                    );
                }
            }
        }
        (placements[idx].image.col, placements[idx].image.row)
    }
}

/// Validate a new relative placement `(id, placement)` under `link` and
/// return the parent's absolute origin. Rejects self-parenting, cycles and
/// chains deeper than `MAX_PARENT_DEPTH`.
pub(super) fn parent_origin(
    placements: &[Placed],
    link: &ParentLink,
    id: u32,
    placement: u32,
) -> Result<(u16, i32), &'static str> {
    if link.id == id && (link.placement == 0 || link.placement == placement) {
        return Err("EINVAL:placement cannot be its own parent");
    }
    let index = ParentIndex::new(placements);
    let parent = index
        .find(link)
        .ok_or("ENOPARENT:parent placement not found")?;
    let mut cur = parent;
    for _ in 0..MAX_PARENT_DEPTH {
        let placed = &placements[cur];
        if placement != 0 && placed.image.id == id && placed.image.placement_id == placement {
            return Err("EINVAL:parent placement cycle");
        }
        let Some(next) = placed.parent.and_then(|link| index.find(&link)) else {
            return Ok(index.resolve(placements, parent));
        };
        cur = next;
    }
    Err("EINVAL:parent chain too deep")
}

/// Remove placements whose parent no longer exists, transitively; returns
/// the image ids removed.
pub(super) fn prune_orphans(placements: &mut Vec<Placed>) -> Vec<u32> {
    let mut removed = Vec::new();
    while placements.iter().any(|placed| placed.parent.is_some()) {
        let index = ParentIndex::new(placements);
        let keep: Vec<bool> = placements
            .iter()
            .enumerate()
            .map(|(i, placed)| {
                placed
                    .parent
                    .is_none_or(|link| index.find(&link).is_some_and(|j| j != i))
            })
            .collect();
        if keep.iter().all(|keep| *keep) {
            break;
        }
        let mut flags = keep.into_iter();
        placements.retain(|placed| {
            let keep = flags.next().unwrap_or(true);
            if !keep {
                removed.push(placed.image.id);
            }
            keep
        });
    }
    removed
}
