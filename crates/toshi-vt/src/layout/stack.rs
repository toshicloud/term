use super::{FloatingPane, FocusDir, PaneRect, PaneTree};

impl PaneTree {
    /// Select a retained stack member as its stack's active member. True when
    /// `session` is a stack member (even when it was already active).
    ///
    /// Refuses (`false`, tree unchanged) when the tree is malformed. In a
    /// [`Self::Layers`] root a floating `session` is raised to the top of the
    /// floating list (true, even when already top) and its desired geometry is
    /// unchanged; a tiled member keeps the classic stack semantics.
    pub fn activate(&mut self, session: u32) -> bool {
        if self.validate().is_err() {
            return false;
        }
        self.try_mutate(|t| t.activate_any(session))
    }

    fn activate_any(&mut self, session: u32) -> bool {
        match self {
            Self::Layers { tiled, floating } => {
                if let Some(index) = floating.iter().position(|f| f.session == session) {
                    let pane = floating.remove(index);
                    floating.push(pane);
                    return true;
                }
                match tiled {
                    Some(tiled) => tiled.activate_inner(session),
                    None => false,
                }
            }
            _ => self.activate_inner(session),
        }
    }

    fn activate_inner(&mut self, session: u32) -> bool {
        match self {
            Self::Leaf { .. } => false,
            Self::Stack { active, members } => {
                if members.contains(&session) {
                    *active = session;
                    true
                } else {
                    false
                }
            }
            Self::Split { first, second, .. } => {
                first.activate_inner(session) || second.activate_inner(session)
            }
            // `Layers` is root-only and handled by `activate_any`; a nested one
            // is invalid and never reaches this helper.
            Self::Layers { .. } => false,
        }
    }

    /// True when `id` is in the classic tiled portion: the classic membership
    /// for a classic root, or tiled membership for a [`Self::Layers`] root.
    /// Floating IDs are not counted.
    pub fn tiled_contains(&self, id: u32) -> bool {
        match self {
            Self::Layers { tiled, .. } => tiled.as_deref().is_some_and(|t| t.contains(id)),
            _ => self.contains(id),
        }
    }

    /// The desired placement of a floating pane at a [`Self::Layers`] root, or
    /// `None` when `id` is not floating. Never projected into an area.
    pub fn floating_rect(&self, id: u32) -> Option<PaneRect> {
        match self {
            Self::Layers { floating, .. } => {
                floating.iter().find(|f| f.session == id).map(|f| f.rect)
            }
            _ => None,
        }
    }

    fn floating_index(&self, id: u32) -> Option<usize> {
        match self {
            Self::Layers { floating, .. } => floating.iter().position(|f| f.session == id),
            _ => None,
        }
    }

    /// Float `id` with the desired placement `desired`.
    ///
    /// Refuses (`false`, tree unchanged) a malformed tree, an absent ID, or a
    /// nonpositive desired size. An already-floating `id` has only its desired
    /// rectangle replaced, in place and in order; an identical request is
    /// `true` with no tree change. Otherwise the ID is removed from the tiled
    /// portion (including one stack member) and appended on top; floating a
    /// sole classic leaf yields a floating-only root (`tiled: None`).
    pub fn float_leaf(&mut self, id: u32, desired: PaneRect) -> bool {
        if desired.cols == 0 || desired.rows == 0 {
            return false;
        }
        if self.validate().is_err() || !self.contains(id) {
            return false;
        }
        self.try_mutate(|t| t.float_leaf_any(id, desired))
    }

    fn float_leaf_any(&mut self, id: u32, desired: PaneRect) -> bool {
        if let Self::Layers { floating, .. } = self
            && let Some(pane) = floating.iter_mut().find(|f| f.session == id)
        {
            if pane.rect != desired {
                pane.rect = desired;
            }
            return true;
        }
        match self {
            Self::Layers { tiled, floating } => {
                let sole_leaf =
                    matches!(tiled.as_deref(), Some(Self::Leaf { session }) if *session == id);
                let Some(node) = tiled.as_mut() else {
                    return false;
                };
                if !node.contains(id) {
                    return false;
                }
                if !node.remove_leaf_inner(id) {
                    return false;
                }
                if sole_leaf {
                    *tiled = None;
                }
                floating.push(FloatingPane {
                    session: id,
                    rect: desired,
                });
                true
            }
            _ => {
                let sole_leaf = matches!(self, Self::Leaf { session } if *session == id);
                if !self.remove_leaf_inner(id) {
                    return false;
                }
                let tiled = if sole_leaf {
                    None
                } else {
                    Some(Box::new(self.clone()))
                };
                *self = Self::Layers {
                    tiled,
                    floating: vec![FloatingPane {
                        session: id,
                        rect: desired,
                    }],
                };
                true
            }
        }
    }

    /// Return a floating pane to the tiled tree.
    ///
    /// `Some(target)` docks `id` as a 50/50 split beside the tiled `target`,
    /// with the same before/after semantics as [`Self::move_leaf`]. `None` is
    /// allowed only for a floating-only root (`tiled` absent): it installs
    /// `id` as the sole tiled leaf and leaves the other floats in order.
    ///
    /// Refuses (`false`, tree unchanged) a malformed tree, an `id` that is not
    /// floating, `Some(target)` when `target` is absent or floating, or `None`
    /// when a tiled portion exists.
    pub fn dock_leaf(&mut self, id: u32, target: Option<u32>, side: FocusDir) -> bool {
        if self.validate().is_err() || self.floating_index(id).is_none() {
            return false;
        }
        match target {
            Some(target) => {
                if !self.tiled_contains(target) {
                    return false;
                }
                self.try_mutate(|t| t.dock_leaf_beside(id, target, side))
            }
            None => {
                if !matches!(self, Self::Layers { tiled: None, .. }) {
                    return false;
                }
                self.try_mutate(|t| t.dock_leaf_sole(id))
            }
        }
    }

    fn dock_leaf_beside(&mut self, id: u32, target: u32, side: FocusDir) -> bool {
        let Self::Layers { tiled, floating } = self else {
            return false;
        };
        let Some(tiled) = tiled.as_mut() else {
            return false;
        };
        let Some(index) = floating.iter().position(|f| f.session == id) else {
            return false;
        };
        floating.remove(index);
        let (dir, source_second) = side.split_toward();
        if source_second {
            tiled.split_leaf_inner(target, id, dir)
        } else {
            tiled.split_leaf_before_inner(target, id, dir)
        }
    }

    fn dock_leaf_sole(&mut self, id: u32) -> bool {
        let Self::Layers { tiled, floating } = self else {
            return false;
        };
        if tiled.is_some() {
            return false;
        }
        let Some(index) = floating.iter().position(|f| f.session == id) else {
            return false;
        };
        floating.remove(index);
        *tiled = Some(Box::new(Self::Leaf { session: id }));
        true
    }

    /// Run `mutate` on a clone, normalize the result and commit it only when
    /// the candidate is valid. A refusal therefore leaves `self` byte-for-byte
    /// unchanged (IDs, desired rectangles, stack activity and float order).
    pub(super) fn try_mutate(&mut self, mutate: impl FnOnce(&mut Self) -> bool) -> bool {
        if self.validate().is_err() {
            return false;
        }
        let mut candidate = self.clone();
        if !mutate(&mut candidate) {
            return false;
        }
        candidate.normalize();
        if candidate.validate().is_err() {
            return false;
        }
        *self = candidate;
        true
    }
}
