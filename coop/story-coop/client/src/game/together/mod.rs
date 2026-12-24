//! Story Co-op 0.9.0: the story is the same on both screens.
//!
//! - [`marks`]: the mission's markers on the Story Host's map, on the friend's map too.
//! - [`words`]: the objective line.
//! - [`radio`]: a car's radio plays the same for everyone who hears it, the radio plugin's stations included.
//! - [`doors`]: a door of a building that one player opens is open for the other; one that the mission unlocked for the
//!   host is unlocked for the friend.
//! - [`scene`]: the mission's cutscenes play on the friend's screen too. The host alone can skip them.
//!
//! What goes between the games is `revived_proto::Story`; it waits in `game::STORY_OUT` and `game::STORY_IN`.

use super::*;

mod doors;
mod marks;
mod plugin;
mod radio;
mod scene;
pub(in crate::game) use scene::cast_lines;
pub(super) mod sites;
mod words;

use revived_proto::{coop_flags, coop_role, Story};

/// A friend further off than this lives in their own part of the city: the host's doors and cutscenes aren't theirs.
const WITH_HOST_M: f32 = 220.0;

#[derive(Default)]
pub(super) struct Together {
    /// The session all of this was said to (`SESSION_NO`).
    session: u32,
    marks: marks::Marks,
    words: words::Words,
    radio: radio::Cars,
    doors: doors::Doors,
    scene: scene::Scenes,
}

impl Together {
    /// The people and cars of the cutscene that plays here: they aren't our own world's, which is kept empty near the host.
    pub(super) fn on_stage(&self) -> impl Iterator<Item = usize> + '_ {
        self.scene.stage.iter().copied()
    }

    /// A cutscene fills the screen: nothing of ours over it.
    pub(super) fn in_scene(&self) -> bool {
        self.scene.plays()
    }

    /// Another session: its server knows nothing of what the last one was told.
    fn in_session(&mut self, no: u32) {
        if std::mem::replace(&mut self.session, no) != no {
            self.marks.untold();
            self.words.untold();
            self.scene.untold();
        }
    }
}

/// Is it time again? `every` after the last time.
fn due(last: &mut Option<Instant>, every: Duration) -> bool {
    if last.is_some_and(|t| t.elapsed() < every) {
        return false;
    }
    *last = Some(Instant::now());
    true
}

/// Who is the Story Host, if anyone is.
fn story_host() -> Option<u8> {
    let roles = crate::game::COOP_ROLES.lock().ok()?;
    roles.iter().find(|(_, (_, flags))| flags & coop_flags::STORY_HOST != 0).map(|(id, _)| *id)
}

impl World {
    /// What a mission of this game's own wrote is nobody's any more: it was taken down.
    pub(super) fn objective_leftover(&mut self) {
        self.together.words.leftover = true;
    }

    /// Every game tick there is a player to play: also while a cutscene runs or a menu is open.
    pub(super) fn together_tick(&mut self, local: usize, peers: &[Peer]) {
        self.together.in_session(crate::game::SESSION_NO.load(Relaxed));
        let (role, flags) = coop::my_role_and_flags();
        let in_coop = role != coop_role::NONE;
        let hosting = in_coop && flags & coop_flags::STORY_HOST != 0;
        let host = story_host();
        // SAFETY: `local` is a live ped (the caller's check).
        let here = unsafe { engine::position(local) };
        let own_area = AMBIENT_HOST.load(Relaxed) & 0x100 != 0;
        let with_host = in_coop
            && !hosting
            && !own_area
            && peers.iter().any(|p| Some(p.id) == host && p.at.distance(here) <= WITH_HOST_M);

        let news = crate::game::STORY_IN.lock().map(|mut q| std::mem::take(&mut *q)).unwrap_or_default();
        for (from, what) in news {
            // The server lets nobody else say these; 0 is the session's end.
            match what {
                Story::Marks(marks) => self.together.marks.theirs(marks),
                Story::Objective { text, shown } => self.together.words.theirs(text, shown),
                Story::Scene(s) => self.together.scene.theirs(s),
                Story::Part(p) => self.together.scene.theirs_too(p),
                Story::CarHit(hit) => self.car_hit_heard(local, from, hit),
                Story::Board(b) => self.board_heard(local, from, b),
                Story::Gift { weapon, ammo } => self.gift_heard(local, weapon, ammo),
                Story::Radio(r) => self.together.radio.theirs(from, r),
                Story::Door(d) => self.together.doors.theirs(d, Some(from) == host),
            }
        }
        crumb("story-marks");
        self.marks_tick(hosting, in_coop);
        crumb("story-words");
        self.together.words.tick(hosting);
        crumb("story-radio");
        self.radio_tick(local, in_coop, peers);
        crumb("story-doors");
        self.doors_tick(local, in_coop && !peers.is_empty(), hosting, hosting || with_host);
        crumb("story-scene");
        self.scene_tick(local, hosting, with_host);
        crumb("story-guns");
        self.guns_tick(local, role, hosting, in_coop, !peers.is_empty());
    }
}
