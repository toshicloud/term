use super::{PaneRect, PaneTree, SplitDir};

impl PaneTree {
    /// Layout leaves inside `area`. A 1-cell gap is reserved on the split axis
    /// so chrome can draw a sash.
    pub fn layout(&self, area: PaneRect) -> Vec<(u32, PaneRect)> {
        let mut out = Vec::new();
        self.layout_into(area, &mut out);
        out
    }

    /// The visible projection: active stack members only, in tree order.
    pub fn visible_sessions(&self) -> Vec<u32> {
        match self {
            Self::Leaf { session } => vec![*session],
            Self::Stack { active, .. } => vec![*active],
            Self::Split { first, second, .. } => {
                let mut out = first.visible_sessions();
                out.extend(second.visible_sessions());
                out
            }
            // Active tiled members first, then every float.
            Self::Layers { tiled, floating } => {
                let mut out = tiled
                    .as_deref()
                    .map(|t| t.visible_sessions())
                    .unwrap_or_default();
                out.extend(floating.iter().map(|f| f.session));
                out
            }
        }
    }

    /// Visible tiles only: exactly [`Self::layout`] restricted to the active
    /// member of each stack, in the same order.
    pub fn layout_visible(&self, area: PaneRect) -> Vec<(u32, PaneRect)> {
        let visible = self.visible_sessions();
        self.layout(area)
            .into_iter()
            .filter(|(session, _)| visible.contains(session))
            .collect()
    }

    /// The active member of the stack containing `session`, when `session`
    /// is a stack member. Floats have no stack.
    pub fn stack_active(&self, session: u32) -> Option<u32> {
        match self {
            Self::Leaf { .. } => None,
            Self::Stack { active, members } => members.contains(&session).then_some(*active),
            Self::Split { first, second, .. } => first
                .stack_active(session)
                .or_else(|| second.stack_active(session)),
            Self::Layers { tiled, .. } => tiled.as_deref().and_then(|t| t.stack_active(session)),
        }
    }

    fn layout_into(&self, area: PaneRect, out: &mut Vec<(u32, PaneRect)>) {
        match self {
            Self::Leaf { session } => out.push((*session, area)),
            // Every member keeps the stack's tile rectangle.
            Self::Stack { members, .. } => {
                for session in members {
                    out.push((*session, area));
                }
            }
            Self::Split {
                dir,
                ratio,
                first,
                second,
            } => {
                let ratio = ratio.clamp(0.15, 0.85);
                match dir {
                    SplitDir::Vertical => {
                        let gap = 1u16;
                        let usable = area.cols.saturating_sub(gap);
                        let left = ((usable as f32) * ratio).round() as u16;
                        let left = left.max(1).min(usable.saturating_sub(1));
                        first.layout_into(
                            PaneRect {
                                x: area.x,
                                y: area.y,
                                cols: left,
                                rows: area.rows,
                            },
                            out,
                        );
                        second.layout_into(
                            PaneRect {
                                x: area.x.saturating_add(left).saturating_add(gap),
                                y: area.y,
                                cols: usable.saturating_sub(left),
                                rows: area.rows,
                            },
                            out,
                        );
                    }
                    SplitDir::Horizontal => {
                        let gap = 1u16;
                        let usable = area.rows.saturating_sub(gap);
                        let top = ((usable as f32) * ratio).round() as u16;
                        let top = top.max(1).min(usable.saturating_sub(1));
                        first.layout_into(
                            PaneRect {
                                x: area.x,
                                y: area.y,
                                cols: area.cols,
                                rows: top,
                            },
                            out,
                        );
                        second.layout_into(
                            PaneRect {
                                x: area.x,
                                y: area.y.saturating_add(top).saturating_add(gap),
                                cols: area.cols,
                                rows: usable.saturating_sub(top),
                            },
                            out,
                        );
                    }
                }
            }
            // Full tiled layout first, then each float projected into `area`.
            Self::Layers { tiled, floating } => {
                if let Some(tiled) = tiled {
                    tiled.layout_into(area, out);
                }
                for pane in floating {
                    out.push((pane.session, project_floating(pane.rect, area)));
                }
            }
        }
    }
}

/// Project a floating pane's desired rectangle into `area`.
///
/// Uses the accepted [`PaneRect::fit_within`] and translates the zero-origin
/// result by the area origin. A zero-sized area, an exclusive end that does
/// not fit `u16`, or a projection that fails (for example a zero desired
/// size) yields a zero-sized rectangle at the area origin instead of an
/// overflow or panic.
fn project_floating(desired: PaneRect, area: PaneRect) -> PaneRect {
    let origin = PaneRect {
        x: area.x,
        y: area.y,
        cols: 0,
        rows: 0,
    };
    if area.x.checked_add(area.cols).is_none() || area.y.checked_add(area.rows).is_none() {
        return origin;
    }
    match desired.fit_within(area.cols, area.rows) {
        Some(fit) => PaneRect {
            x: area.x.saturating_add(fit.x),
            y: area.y.saturating_add(fit.y),
            cols: fit.cols,
            rows: fit.rows,
        },
        None => origin,
    }
}
