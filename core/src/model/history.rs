use super::Project;

/// Undo/redo as whole-project snapshots (projects are tiny).
#[derive(Debug, Default)]
pub struct History {
    undo: Vec<Project>,
    redo: Vec<Project>,
}

const LIMIT: usize = 100;

impl History {
    /// Record `current` before it gets modified.
    pub fn checkpoint(&mut self, current: &Project) {
        self.undo.push(current.clone());
        if self.undo.len() > LIMIT {
            self.undo.remove(0);
        }
        self.redo.clear();
    }

    /// Drop the last checkpoint if nothing actually changed since.
    pub fn discard_if_unchanged(&mut self, current: &Project) {
        if self.undo.last() == Some(current) {
            self.undo.pop();
        }
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub fn undo(&mut self, current: &mut Project) -> bool {
        let Some(mut prev) = self.undo.pop() else { return false };
        prev.ensure_ids_above(current);
        self.redo.push(std::mem::replace(current, prev));
        true
    }

    pub fn redo(&mut self, current: &mut Project) -> bool {
        let Some(mut next) = self.redo.pop() else { return false };
        next.ensure_ids_above(current);
        self.undo.push(std::mem::replace(current, next));
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Track;

    #[test]
    fn undo_redo() {
        let mut h = History::default();
        let mut p = Project::new();
        h.checkpoint(&p);
        p.tracks[0].muted = true;
        assert!(h.undo(&mut p));
        assert!(!p.tracks[0].muted);
        assert!(h.redo(&mut p));
        assert!(p.tracks[0].muted);
        assert!(!h.can_redo());

        h.checkpoint(&p);
        h.discard_if_unchanged(&p);
        assert!(h.can_undo()); // the first checkpoint is still there
        assert_eq!(p.tracks[1], Track::default());
    }
}
