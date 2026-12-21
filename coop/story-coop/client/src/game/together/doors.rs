//! Doors of buildings. One that a player opens or shuts does so for the other as well; one that is unlocked in the Story
//! Host's game (a mission's script did it) is unlocked for a friend who plays along. No door is ever locked here: that
//! could shut somebody in.

use super::sites::{self, call};
use super::*;
use revived_proto::Door;

const N_DOOR_OF_OBJECT: u64 = 0x00D3_1BCE_4663_9701;
const N_DOOR_OPEN: u64 = 0x5682_93CB_26F4_DBBC;
const N_DOOR_SET_OPEN: u64 = 0xD861_1357_9EC7_9365;
const N_DOOR_IS_LOCKED: u64 = 0x3ADE_A79D_DF95_AD81;
const N_DOOR_IS_BROKEN: u64 = 0xDD4A_A653_EA2F_8271;
const N_DOOR_FLAGS: u64 = 0x3952_69F1_9E3F_424E;

const LOOK_EVERY: Duration = Duration::from_millis(250);
const NEAR_M: f32 = 12.0;
/// Doors hang where they hang; two of a kind can be a step apart.
const SAME_PLACE_M: f32 = 0.5;
/// Moved by less than this (of 100) it hasn't moved.
const MOVED: i32 = 12;
/// After we moved a door it swings for a while; that isn't this player's doing.
const SWINGS: Duration = Duration::from_millis(1800);
/// The Story Host says every door near them once in a while: the friend's may be locked, or shut.
const AGAIN: Duration = Duration::from_secs(20);
/// Word about a door that isn't loaded here is kept this long.
const KEEP: Duration = Duration::from_secs(60);
/// Faster than this nobody opens doors, and a whole street of them goes by.
const ON_FOOT_MPS: f32 = 9.0;
/// The lock among a door's flags.
const LOCKED: i32 = 1;

/// A door near us.
#[derive(Debug)]
struct Seen {
    id: u64,
    model: u32,
    /// Where its object stood when first seen (it turns as it swings, around this point).
    at: Vec3,
    /// How far open, as the others know it, and whether it is locked here.
    known: i32,
    locked: bool,
    told_at: Option<Instant>,
    quiet_until: Option<Instant>,
    /// We unlocked it for the host's mission.
    unlocked: bool,
}

#[derive(Default)]
pub(super) struct Doors {
    last: Option<Instant>,
    seen: BTreeMap<(usize, u32), Seen>,
    theirs: Vec<(Door, bool, Instant)>,
}

#[derive(Debug, PartialEq)]
enum News {
    None,
    /// Say how it is now.
    Tell,
}

impl Seen {
    /// A look at the door: is there something to tell the others?
    fn look(&mut self, open: i32, locked: bool, hosting: bool, now: Instant) -> News {
        if self.quiet_until.is_some_and(|t| now < t) {
            return News::None;
        }
        if self.quiet_until.take().is_some() {
            // Where it came to rest after the other player's push is where it is.
            (self.known, self.locked) = (open, locked);
            return News::None;
        }
        let moved = (open - self.known).abs() >= MOVED || (open == 0) != (self.known == 0) && (open - self.known).abs() >= 4;
        let lock = hosting && locked != self.locked;
        let again = hosting && self.told_at.is_none_or(|t| now.duration_since(t) >= AGAIN);
        if !(moved || lock || again) {
            return News::None;
        }
        (self.known, self.locked, self.told_at) = (open, locked, Some(now));
        News::Tell
    }
}

impl Doors {
    pub(super) fn theirs(&mut self, d: Door, from_host: bool) {
        self.theirs.retain(|(old, _, _)| old.model != d.model || old.at != d.at);
        if self.theirs.len() < 256 {
            self.theirs.push((d, from_host, Instant::now()));
        }
    }
}

impl World {
    /// `with_others`: there is somebody to tell. `together`: the Story Host, or a friend near them.
    pub(super) fn doors_tick(&mut self, local: usize, with_others: bool, hosting: bool, together: bool) {
        if !sites::DOOR_OK.load(Relaxed) || !due(&mut self.together.doors.last, LOOK_EVERY) {
            return;
        }
        let natives = (
            self.native(N_DOOR_OF_OBJECT),
            self.native(N_DOOR_OPEN),
            self.native(N_DOOR_SET_OPEN),
            self.native(N_DOOR_IS_LOCKED),
            self.native(N_DOOR_IS_BROKEN),
            self.native(N_DOOR_FLAGS),
        );
        let (Some(n_door), Some(n_open), Some(n_set), Some(n_locked), Some(n_broken), Some(n_flags)) = natives else { return };
        // `_REQUEST_SET_DOOR_FLAGS(door, by a script, which flags, their values, which to leave to the others again)`.
        let flags = |id: u64, which: i32, on: i32, leave: i32| unsafe {
            cmd::invoke(n_flags, Args::new().u64(id).bool(true).i32(which).i32(on).i32(leave), 0);
        };
        let d = &mut self.together.doors;
        if !with_others || !together {
            // Alone again: a door we unlocked is the game's own once more.
            for ((o, slot), s) in std::mem::take(&mut d.seen) {
                if s.unlocked && engine::Pool::Objects.slot_of(o) == Some(slot) {
                    flags(s.id, 0, 0, LOCKED);
                }
            }
            d.theirs.clear();
            return;
        }
        d.theirs.retain(|(_, _, since)| since.elapsed() < KEEP);
        // SAFETY: live objects of the title's pool; script commands as its own scripts call them.
        unsafe {
            let me = engine::position(local);
            let quick = engine::velocity(local).is_some_and(|v| v.x.hypot(v.y) > ON_FOOT_MPS)
                || engine::ped_vehicle(local).and_then(|c| engine::velocity(c)).is_some_and(|v| v.x.hypot(v.y) > ON_FOOT_MPS);
            if quick {
                return;
            }
            let now = Instant::now();
            let mut here = BTreeSet::new();
            for o in engine::Pool::Objects.live() {
                let at = engine::position(o);
                if at.distance(me) > NEAR_M || here.len() >= 48 {
                    continue;
                }
                let Some(slot) = engine::Pool::Objects.slot_of(o) else { continue };
                let key = (o, slot);
                if !d.seen.contains_key(&key) {
                    // Asked by its number: a script handle for every object near a player filled the game's table of
                    // them (see `objects::obj_state`). Only a door gets one, once.
                    if !call!(sites::IS_DOOR, fn(u32) -> bool, engine::entity_id(o)) {
                        continue;
                    }
                    let id = cmd::invoke(n_door, Args::new().handle(Handle(engine::script_handle(o))), 1).u64();
                    if id == 0 {
                        continue;
                    }
                    d.seen.insert(key, Seen { id, model: engine::model_of(o) as u32, at, known: 0, locked: true, told_at: None, quiet_until: Some(now), unlocked: false });
                }
                here.insert(key);
                let Some(s) = d.seen.get_mut(&key) else { continue };
                if cmd::invoke(n_broken, Args::new().u64(s.id), 1).bool() {
                    continue;
                }
                let ratio = cmd::invoke(n_open, Args::new().u64(s.id), 1).f32();
                let open = if ratio.is_finite() { (ratio.clamp(-1.0, 1.0) * 100.0).round() as i32 } else { 0 };
                let locked = cmd::invoke(n_locked, Args::new().u64(s.id), 1).bool();
                let word = d.theirs.iter().position(|(t, _, _)| t.model == s.model && Vec3::new(t.at[0], t.at[1], t.at[2]).distance(s.at) <= SAME_PLACE_M);
                if let Some((t, from_host, _)) = word.map(|i| d.theirs.swap_remove(i)) {
                    let want = i32::from(t.open);
                    if locked && hosting {
                        continue; // the mission here wants it shut, whatever the friend's game thinks
                    }
                    // The host's mission has this door unlocked. It is opened in the next look, when it can be.
                    if locked && from_host && (!t.locked || want.abs() >= MOVED) {
                        flags(s.id, LOCKED, 0, 0);
                        if !std::mem::replace(&mut s.unlocked, true) {
                            d.theirs.push((t, from_host, now));
                        }
                        continue;
                    } else if s.unlocked && from_host && t.locked && want == 0 {
                        flags(s.id, 0, 0, LOCKED);
                        s.unlocked = false;
                    }
                    if (want - open).abs() >= MOVED {
                        cmd::invoke(n_set, Args::new().u64(s.id).f32(want as f32 / 100.0).bool(false).i32(0), 0);
                        s.quiet_until = Some(now + SWINGS);
                    }
                    s.known = want;
                    s.told_at = Some(now);
                    continue;
                }
                if s.look(open, locked, hosting, now) == News::Tell {
                    crate::game::story_out(Story::Door(Door { model: s.model, at: [s.at.x, s.at.y, s.at.z], open: open as i8, locked }));
                }
            }
            // Forgotten only when the object is gone: one we walked away from keeps its place and its handle.
            d.seen.retain(|k, _| here.contains(k) || engine::Pool::Objects.slot_of(k.0) == Some(k.1));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn door() -> Seen {
        Seen { id: 1, model: 2, at: Vec3::new(0.0, 0.0, 0.0), known: 0, locked: false, told_at: None, quiet_until: None, unlocked: false }
    }

    #[test]
    fn opening_and_shutting_is_told_and_trembling_is_not() {
        let (mut d, t) = (door(), Instant::now());
        assert_eq!(d.look(2, false, false, t), News::None);
        assert_eq!(d.look(40, false, false, t), News::Tell);
        assert_eq!(d.look(45, false, false, t), News::None);
        assert_eq!(d.look(95, false, false, t), News::Tell);
        assert_eq!(d.look(0, false, false, t), News::Tell);
        assert_eq!(d.look(0, false, false, t), News::None);
    }

    #[test]
    fn the_other_players_push_is_not_told_back() {
        let (mut d, t) = (door(), Instant::now());
        d.known = 90;
        d.quiet_until = Some(t + SWINGS);
        assert_eq!(d.look(30, false, true, t), News::None);
        // It came to rest a little elsewhere.
        assert_eq!(d.look(70, false, true, t + SWINGS), News::None);
        assert_eq!(d.look(70, false, false, t + SWINGS), News::None);
        assert_eq!(d.look(0, false, false, t + SWINGS), News::Tell);
    }

    #[test]
    fn only_the_host_tells_of_locks() {
        let (mut d, t) = (door(), Instant::now());
        d.told_at = Some(t);
        assert_eq!(d.look(0, true, false, t), News::None);
        assert_eq!(d.look(0, true, true, t), News::Tell);
        assert_eq!(d.look(0, true, true, t), News::None);
        assert_eq!(d.look(0, true, true, t + AGAIN), News::Tell, "for a friend whose door wasn't there yet");
    }
}
