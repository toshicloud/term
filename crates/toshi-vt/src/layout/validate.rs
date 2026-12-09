use super::PaneTree;

impl PaneTree {
    /// Structural validation: every pane ID occurs exactly once, every stack
    /// has at least two members and an active member among them.
    ///
    /// A [`Self::Layers`] node is valid only at the root. Its floating list
    /// must be nonempty, every desired size positive, and every ID unique
    /// across the tiled and floating portions; the tiled subtree follows the
    /// classic rules and may not contain another `Layers`.
    pub fn validate(&self) -> Result<(), String> {
        let mut seen = std::collections::HashSet::new();
        match self {
            Self::Layers { tiled, floating } => {
                if floating.is_empty() {
                    return Err("a floating layer needs at least one pane".into());
                }
                if let Some(tiled) = tiled {
                    tiled.validate_into(&mut seen)?;
                }
                for pane in floating {
                    if pane.rect.cols == 0 || pane.rect.rows == 0 {
                        return Err("a floating pane needs a positive desired size".into());
                    }
                    if !seen.insert(pane.session) {
                        return Err(format!("pane {} appears twice", pane.session));
                    }
                }
                Ok(())
            }
            _ => self.validate_into(&mut seen),
        }
    }

    fn validate_into(&self, seen: &mut std::collections::HashSet<u32>) -> Result<(), String> {
        match self {
            Self::Leaf { session } => {
                if !seen.insert(*session) {
                    return Err(format!("pane {session} appears twice"));
                }
                Ok(())
            }
            Self::Stack { active, members } => {
                if members.len() < 2 {
                    return Err("a stack needs at least two members".into());
                }
                if !members.contains(active) {
                    return Err("the active member is not in the stack".into());
                }
                for member in members {
                    if !seen.insert(*member) {
                        return Err(format!("pane {member} appears twice"));
                    }
                }
                Ok(())
            }
            Self::Split { first, second, .. } => {
                first.validate_into(seen)?;
                second.validate_into(seen)
            }
            Self::Layers { .. } => Err("Layers is only allowed at the root".into()),
        }
    }
}
