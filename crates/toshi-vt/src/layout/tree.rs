use super::{FocusDir, PaneTree, SplitDir};

impl PaneTree {
    /// A tree containing only `session`.
    pub fn leaf(session: u32) -> Self {
        Self::Leaf { session }
    }

    /// All session ids in the tree.
    pub fn sessions(&self) -> Vec<u32> {
        let mut out = Vec::new();
        self.collect(&mut out);
        out
    }

    fn collect(&self, out: &mut Vec<u32>) {
        match self {
            Self::Leaf { session } => out.push(*session),
            Self::Stack { members, .. } => out.extend(members.iter().copied()),
            Self::Split { first, second, .. } => {
                first.collect(out);
                second.collect(out);
            }
            // Tiled members first, then the floating IDs in list order.
            Self::Layers { tiled, floating } => {
                if let Some(tiled) = tiled {
                    tiled.collect(out);
                }
                out.extend(floating.iter().map(|f| f.session));
            }
        }
    }

    /// Whether `session` appears in the tree.
    pub fn contains(&self, session: u32) -> bool {
        match self {
            Self::Leaf { session: id } => *id == session,
            Self::Stack { members, .. } => members.contains(&session),
            Self::Split { first, second, .. } => {
                first.contains(session) || second.contains(session)
            }
            Self::Layers { tiled, floating } => {
                tiled.as_deref().is_some_and(|t| t.contains(session))
                    || floating.iter().any(|f| f.session == session)
            }
        }
    }

    /// Split the leaf `session` in `dir`, attaching `new_session` as the second child.
    ///
    /// Refuses (`false`, tree unchanged) when `session` is missing, when
    /// `new_session` already occurs anywhere in the tree (no duplicate pane
    /// IDs), or when the tree is malformed: duplicated pane IDs, a stack with
    /// fewer than two members, or an active member outside its stack. In a
    /// [`Self::Layers`] root the split happens in the tiled portion; a floating
    /// `session` is refused unchanged.
    pub fn split_leaf(&mut self, session: u32, new_session: u32, dir: SplitDir) -> bool {
        if self.validate().is_err() || self.contains(new_session) {
            return false;
        }
        self.try_mutate(|t| t.split_leaf_any(session, new_session, dir))
    }

    fn split_leaf_any(&mut self, session: u32, new_session: u32, dir: SplitDir) -> bool {
        match self {
            Self::Layers { tiled, .. } => match tiled {
                Some(tiled) => tiled.split_leaf_inner(session, new_session, dir),
                None => false,
            },
            _ => self.split_leaf_inner(session, new_session, dir),
        }
    }

    pub(super) fn split_leaf_inner(
        &mut self,
        session: u32,
        new_session: u32,
        dir: SplitDir,
    ) -> bool {
        match self {
            Self::Leaf { session: id } if *id == session => {
                *self = Self::Split {
                    dir,
                    ratio: 0.5,
                    first: Box::new(Self::Leaf { session }),
                    second: Box::new(Self::Leaf {
                        session: new_session,
                    }),
                };
                true
            }
            Self::Stack { members, .. } if members.contains(&session) => {
                // Splitting a member splits the whole stack tile.
                let stack = self.clone();
                *self = Self::Split {
                    dir,
                    ratio: 0.5,
                    first: Box::new(stack),
                    second: Box::new(Self::Leaf {
                        session: new_session,
                    }),
                };
                true
            }
            Self::Split { first, second, .. } => {
                first.split_leaf_inner(session, new_session, dir)
                    || second.split_leaf_inner(session, new_session, dir)
            }
            _ => false,
        }
    }

    /// Set the split that directly contains `session` so that leaf gets `share`
    /// of the parent (clamped 0.15–0.85, same as [`Self::layout`]).
    ///
    /// Refuses (`false`, tree unchanged) when the tree is malformed. In a
    /// [`Self::Layers`] root the adjustment happens in the tiled portion; a
    /// floating `session` is refused unchanged.
    pub fn set_leaf_share(&mut self, session: u32, share: f32) -> bool {
        if self.validate().is_err() {
            return false;
        }
        self.try_mutate(|t| t.set_leaf_share_any(session, share))
    }

    fn set_leaf_share_any(&mut self, session: u32, share: f32) -> bool {
        match self {
            Self::Layers { tiled, .. } => match tiled {
                Some(tiled) => tiled.set_leaf_share_inner(session, share),
                None => false,
            },
            _ => self.set_leaf_share_inner(session, share),
        }
    }

    fn set_leaf_share_inner(&mut self, session: u32, share: f32) -> bool {
        match self {
            Self::Split {
                ratio,
                first,
                second,
                ..
            } => {
                let holds = |node: &Self| {
                    matches!(node, Self::Leaf { session: id } if *id == session)
                        || matches!(node, Self::Stack { members, .. } if members.contains(&session))
                };
                if holds(first) {
                    *ratio = share.clamp(0.15, 0.85);
                    return true;
                }
                if holds(second) {
                    *ratio = (1.0 - share).clamp(0.15, 0.85);
                    return true;
                }
                first.set_leaf_share_inner(session, share)
                    || second.set_leaf_share_inner(session, share)
            }
            _ => false,
        }
    }

    /// Remove a leaf. A split parent collapses to its surviving child and a
    /// valid two-member stack collapses to a leaf.
    ///
    /// Refuses (`false`, tree unchanged) on a malformed tree: duplicated pane
    /// IDs, a stack with fewer than two members (including removing the only
    /// member of a singleton stack), or an active member outside its stack.
    ///
    /// In a [`Self::Layers`] root either portion may be removed; removing a
    /// float preserves the order of the others. Like the classic sole leaf,
    /// removing the sole floating pane of a floating-only workspace returns
    /// `true` while retaining the tree: the owner handles last-pane and
    /// workspace deletion, this helper never produces an empty workspace.
    pub fn remove_leaf(&mut self, session: u32) -> bool {
        if self.validate().is_err() {
            return false;
        }
        self.try_mutate(|t| t.remove_leaf_any(session))
    }

    fn remove_leaf_any(&mut self, session: u32) -> bool {
        if let Self::Layers { tiled, floating } = self {
            if let Some(index) = floating.iter().position(|f| f.session == session) {
                if floating.len() == 1 && tiled.is_none() {
                    // Sole floating pane: retain the tree, matching the classic
                    // sole-leaf convention. The owner deletes the workspace.
                    return true;
                }
                floating.remove(index);
                return true;
            }
            if matches!(tiled.as_deref(), Some(Self::Leaf { session: id }) if *id == session) {
                // Removing the last tiled leaf leaves the floating portion.
                *tiled = None;
                return true;
            }
            return tiled
                .as_mut()
                .is_some_and(|node| node.remove_leaf_inner(session));
        }
        self.remove_leaf_inner(session)
    }

    pub(super) fn remove_leaf_inner(&mut self, session: u32) -> bool {
        match self {
            Self::Leaf { session: id } => *id == session,
            Self::Stack { active, members } => {
                let Some(index) = members.iter().position(|m| *m == session) else {
                    return false;
                };
                if members.len() < 2 {
                    // Malformed stack: removing the member would leave an
                    // empty vector and the wrap below would index past its
                    // end. Boundary validation refuses such a tree first; keep
                    // the inner helper panic-free and unchanged.
                    return false;
                }
                members.remove(index);
                if members.len() == 1 {
                    // A one-member stack collapses to a leaf.
                    *self = Self::Leaf {
                        session: members[0],
                    };
                } else if *active == session {
                    // The following member becomes active, wrapping to the first.
                    *active = members[index % members.len()];
                }
                true
            }
            Self::Split { first, second, .. } => {
                if matches!(first.as_ref(), Self::Leaf { session: id } if *id == session) {
                    *self = (**second).clone();
                    return true;
                }
                if matches!(second.as_ref(), Self::Leaf { session: id } if *id == session) {
                    *self = (**first).clone();
                    return true;
                }
                first.remove_leaf_inner(session) || second.remove_leaf_inner(session)
            }
            // `Layers` is root-only and handled by `remove_leaf_any`; a nested
            // one is invalid and never reaches this helper.
            Self::Layers { .. } => false,
        }
    }

    /// Move the existing pane `source` beside the existing tiled `target`.
    ///
    /// `source` and `target` are pane IDs already present in this tree (the
    /// host-side identities carried by [`PaneTree::Leaf`]; not service
    /// `PaneId`/`ProcessId` values). `source` may be tiled or floating, but
    /// `target` must be tiled: a floating source docks into the tiled portion
    /// as a 50/50 split beside `target`. Returns `false` with the tree
    /// unchanged when `source == target`, when either ID is missing, when
    /// `target` is floating, or when the tree is malformed: any duplicated
    /// pane ID, a stack with fewer than two members, or an active member
    /// outside its stack.
    ///
    /// The candidate is staged on a clone and committed only when the result
    /// validates, so a refusal never leaves a half-mutated tree (no reliance
    /// on `debug_assert`). On success the source is removed and only its
    /// vacated parent collapses; the target is then replaced by a 50/50 split
    /// holding the same `target` and `source` IDs. [`FocusDir::Left`] and
    /// [`FocusDir::Up`] place the source first, `Right` and `Down` place it
    /// second. All surviving split directions, ratios and other leaves are
    /// preserved. A tiled source remains an individual-member move; a stack
    /// member is released from its stack.
    pub fn move_leaf(&mut self, source: u32, target: u32, side: FocusDir) -> bool {
        if source == target {
            return false;
        }
        if self.validate().is_err() || !self.contains(source) || !self.tiled_contains(target) {
            return false;
        }
        self.try_mutate(|t| t.move_leaf_any(source, target, side))
    }

    fn move_leaf_any(&mut self, source: u32, target: u32, side: FocusDir) -> bool {
        let (dir, source_second) = side.split_toward();
        match self {
            Self::Layers { tiled, floating } => {
                if let Some(index) = floating.iter().position(|f| f.session == source) {
                    floating.remove(index);
                    let Some(tiled) = tiled.as_mut() else {
                        return false;
                    };
                    if source_second {
                        tiled.split_leaf_inner(target, source, dir)
                    } else {
                        tiled.split_leaf_before_inner(target, source, dir)
                    }
                } else {
                    match tiled {
                        Some(tiled) if tiled.contains(source) => {
                            tiled.move_leaf_within(source, target, dir, source_second)
                        }
                        _ => false,
                    }
                }
            }
            _ => self.move_leaf_within(source, target, dir, source_second),
        }
    }

    /// Release `source` and place it beside `target`, both already validated as
    /// members of this classic subtree. Panic-free: the inner helpers return
    /// `false` instead of relying on `debug_assert` for release-build atomicity.
    fn move_leaf_within(
        &mut self,
        source: u32,
        target: u32,
        dir: SplitDir,
        source_second: bool,
    ) -> bool {
        if !self.remove_leaf_inner(source) {
            return false;
        }
        if source_second {
            self.split_leaf_inner(target, source, dir)
        } else {
            self.split_leaf_before_inner(target, source, dir)
        }
    }

    /// Replace the leaf `session` with a 50/50 split whose first child is
    /// `first_session` and whose second child keeps `session`.
    pub(super) fn split_leaf_before_inner(
        &mut self,
        session: u32,
        first_session: u32,
        dir: SplitDir,
    ) -> bool {
        match self {
            Self::Leaf { session: id } if *id == session => {
                *self = Self::Split {
                    dir,
                    ratio: 0.5,
                    first: Box::new(Self::Leaf {
                        session: first_session,
                    }),
                    second: Box::new(Self::Leaf { session }),
                };
                true
            }
            Self::Stack { members, .. } if members.contains(&session) => {
                // A member split places the new pane beside the whole stack tile.
                let stack = self.clone();
                *self = Self::Split {
                    dir,
                    ratio: 0.5,
                    first: Box::new(Self::Leaf {
                        session: first_session,
                    }),
                    second: Box::new(stack),
                };
                true
            }
            Self::Split { first, second, .. } => {
                first.split_leaf_before_inner(session, first_session, dir)
                    || second.split_leaf_before_inner(session, first_session, dir)
            }
            _ => false,
        }
    }

    /// Session adjacent to `focused` across a `dir` split, toward the second or first side.
    pub fn neighbor(&self, focused: u32, dir: SplitDir, toward_second: bool) -> Option<u32> {
        match self {
            // Tiled members navigate the classic tree. A float has no tiled
            // position, so a floating `focused` is simply absent and this is
            // `None`.
            Self::Layers { tiled, .. } => tiled
                .as_deref()
                .and_then(|t| t.neighbor_inner(focused, dir, toward_second)),
            _ => self.neighbor_inner(focused, dir, toward_second),
        }
    }

    fn neighbor_inner(&self, focused: u32, dir: SplitDir, toward_second: bool) -> Option<u32> {
        match self {
            // A stack is one tile: its members are entered at the active one.
            Self::Leaf { .. } | Self::Stack { .. } => None,
            Self::Split {
                dir: d,
                first,
                second,
                ..
            } => {
                if *d == dir {
                    if toward_second && first.contains(focused) {
                        return Some(second.first_session());
                    }
                    if !toward_second && second.contains(focused) {
                        return Some(first.first_session());
                    }
                }
                first
                    .neighbor_inner(focused, dir, toward_second)
                    .or_else(|| second.neighbor_inner(focused, dir, toward_second))
            }
            // `Layers` is root-only and handled by `neighbor`; a nested one is
            // invalid and never reaches this helper.
            Self::Layers { .. } => None,
        }
    }

    /// Session that receives focus when this tree is entered.
    pub fn first_session(&self) -> u32 {
        match self {
            Self::Leaf { session } => *session,
            // A stack is entered at its active member.
            Self::Stack { active, .. } => *active,
            Self::Split { first, .. } => first.first_session(),
            // Prefer the tiled tree; otherwise the top-most float. A malformed
            // empty layer has no session to select.
            Self::Layers { tiled, floating } => match tiled {
                Some(tiled) => tiled.first_session(),
                None => floating.last().map(|f| f.session).unwrap_or(0),
            },
        }
    }
}
