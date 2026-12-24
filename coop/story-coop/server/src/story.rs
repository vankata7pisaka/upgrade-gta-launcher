//! Story Co-op 0.9.0: the Story Host's mission markers, objective line and cutscene, kept for a friend who joins later
//! and taken back when that player is the Story Host no more.

use revived_net::proto::{Part, Scene, Story};

/// More people than any mission puts into one scene.
const MAX_PARTS: usize = 16;

#[derive(Debug, Default)]
pub struct Told {
    marks: Option<Story>,
    objective: Option<Story>,
    scene: Option<Story>,
    /// The people of the scene told of last.
    parts: Vec<Part>,
}

impl Told {
    pub fn keep(&mut self, what: &Story) {
        let slot = match what {
            Story::Marks(_) => &mut self.marks,
            Story::Objective { .. } => &mut self.objective,
            Story::Scene(_) => &mut self.scene,
            Story::Part(p) => {
                self.parts.retain(|q| q.scene == p.scene && q.name != p.name);
                if self.parts.len() < MAX_PARTS {
                    self.parts.push(p.clone());
                }
                return;
            }
            _ => return,
        };
        *slot = Some(what.clone());
    }

    /// For a player who wasn't there when it was said.
    pub fn all(&self) -> impl Iterator<Item = Story> + '_ {
        self.parts.iter().cloned().map(Story::Part).chain([&self.marks, &self.objective, &self.scene].into_iter().flatten().cloned())
    }

    /// Forgets it; what is returned takes it off the others' screens.
    pub fn take_back(&mut self) -> Vec<Story> {
        let mut out = Vec::new();
        self.parts.clear();
        if self.marks.take().is_some_and(|m| m != Story::Marks(Vec::new())) {
            out.push(Story::Marks(Vec::new()));
        }
        if matches!(self.objective.take(), Some(Story::Objective { text, .. }) if !text.is_empty()) {
            out.push(Story::Objective { text: String::new(), shown: false });
        }
        if matches!(self.scene.take(), Some(Story::Scene(s)) if s.name != 0) {
            out.push(Story::Scene(Scene::default()));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn who_joins_during_a_cutscene_hears_who_is_in_it() {
        let part = |scene, name, model| Story::Part(Part { scene, name, model, items: Vec::new() });
        let mut t = Told::default();
        for what in [part(1, 7, 70), part(2, 8, 80), part(2, 9, 90), part(2, 8, 81), Story::Scene(Scene { name: 2, people: 2, ..Default::default() })] {
            t.keep(&what);
        }
        let all: Vec<Story> = t.all().collect();
        assert_eq!(all[..2], [part(2, 9, 90), part(2, 8, 81)], "of the last scene only, each once");
        assert!(matches!(all[2], Story::Scene(_)));
        t.take_back();
        assert_eq!(t.all().count(), 0);
    }
}
