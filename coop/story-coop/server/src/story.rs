//! Story Co-op 0.9.0: the Story Host's mission markers, objective line and cutscene, kept for a friend who joins later
//! and taken back when that player is the Story Host no more.

use revived_net::proto::{Scene, Story};

#[derive(Debug, Default)]
pub struct Told {
    marks: Option<Story>,
    objective: Option<Story>,
    scene: Option<Story>,
}

impl Told {
    pub fn keep(&mut self, what: &Story) {
        let slot = match what {
            Story::Marks(_) => &mut self.marks,
            Story::Objective { .. } => &mut self.objective,
            Story::Scene(_) => &mut self.scene,
            _ => return,
        };
        *slot = Some(what.clone());
    }

    /// For a player who wasn't there when it was said.
    pub fn all(&self) -> impl Iterator<Item = Story> + '_ {
        [&self.marks, &self.objective, &self.scene].into_iter().flatten().cloned()
    }

    /// Forgets it; what is returned takes it off the others' screens.
    pub fn take_back(&mut self) -> Vec<Story> {
        let mut out = Vec::new();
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
