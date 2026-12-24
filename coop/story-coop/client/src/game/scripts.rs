//! Upgrade GT(a): the game's running scripts, for finding (and holding) the ones that begin a story mission.

use super::*;
use viper_rt::layout::game::script_thread as st;

/// The module every story mission is run by (the fail screen, the checkpoints, the pass).
const MISSION_MODULE: u32 = 0xB63F_E7D7;
/// A thread in this state is taken down by the game's own next script update (RVA 0x03DE_C110: 5 or 6 calls its `Kill`).
const TO_BE_KILLED: u8 = 5;

/// `u32` in a thread: with [`PASSED_OVER`] in it, the game's script update leaves the thread as it is (same function).
const TURN: usize = 0x34C;
const PASSED_OVER: u32 = 100;

/// Whether that module runs missions, by its script.
pub(super) fn is_mission(s: &Script) -> bool {
    modules(s.at).contains(&MISSION_MODULE)
}

/// What the thread's turn says now.
pub(super) fn turn(s: &Script) -> u32 {
    // SAFETY: a live thread (the callers' list); fails softly.
    unsafe { crate::game::mem::read::<u32>(s.at + TURN) }
}

/// Holds script `s` where it is (`true`), or lets it go on (its turn as it was: `was`).
pub(super) fn hold(s: &Script, on: bool, was: u32) -> bool {
    let live = running().iter().any(|n| (n.at, n.id, n.name) == (s.at, s.id, s.name));
    if live {
        // SAFETY: the live thread's own field, which only the game's script update reads.
        unsafe { std::ptr::write_volatile((s.at + TURN) as *mut u32, if on { PASSED_OVER } else { was }) };
    }
    live
}

/// The modules script thread `at` is linked with, its own program first.
pub(super) fn modules(at: usize) -> Vec<u32> {
    use crate::game::mem;
    let mut progs: Vec<usize> = Vec::new();
    // SAFETY: every pointer is checked, every read fails softly.
    unsafe {
        let own = mem::read::<usize>(at + st::PROGRAM);
        if !mem::ptr_ok(own) {
            return Vec::new();
        }
        progs.push(own);
        let mut i = 0;
        while i < progs.len() && progs.len() < 400 {
            let p = progs[i];
            i += 1;
            let n = mem::read::<u32>(p + st::PROGRAM_IMPORT_COUNT) as usize;
            let t = mem::read::<usize>(p + st::PROGRAM_IMPORTS);
            if n == 0 || n > 1000 || !mem::ptr_ok(t) {
                continue;
            }
            for k in 0..n {
                let m = mem::read::<usize>(t + st::PROGRAM_IMPORT_STRIDE * k);
                if mem::ptr_ok(m) && !progs.contains(&m) {
                    progs.push(m);
                }
            }
        }
        progs.iter().map(|p| mem::read::<u32>(p + st::PROGRAM_HASH)).collect()
    }
}

/// Has the game take script `s` down, if it is still the one that was looked at.
pub(super) fn stop(s: &Script) -> bool {
    let live = running().iter().any(|n| (n.at, n.id, n.name) == (s.at, s.id, s.name));
    if live {
        // SAFETY: the live thread's own state byte, which the game's script update reads.
        unsafe { std::ptr::write_volatile((s.at + st::STATE) as *mut u8, TO_BE_KILLED) };
    }
    live
}

/// A running script: its thread, id, the hash of its name and its state byte.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) struct Script {
    pub at: usize,
    pub id: u32,
    pub name: u32,
    pub state: u8,
}

/// The friends this near are with the host: a mission may begin. (A little further once they were.)
const WITH_M: f32 = 60.0;
/// A mission that has been on this long goes on by itself, whatever other scripts of its own it starts.
const UNDER_WAY: Duration = Duration::from_secs(5);
/// Stopped this often within [`OFTEN_IN`], a script is held instead: something here starts it again and again.
const OFTEN: usize = 3;
const OFTEN_IN: Duration = Duration::from_secs(60);
const SAY_WAIT: Duration = Duration::from_secs(8);
const SAY_EVERY: Duration = Duration::from_secs(45);

/// What is done about a mission script that has just been seen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Rule {
    /// It runs as in single player.
    Free,
    /// The host's: it waits for the friend.
    Wait,
    /// The friend's: the story is the host's, it is taken down before it does anything.
    Stop,
}

/// `lock`: the host's missions wait for the others (F8, the host's to switch off). `furthest`: how far the furthest of the
/// other players is; `None`: nobody else is here. `under_way`: a mission has been on for a while.
fn rule(lock: bool, hosting: bool, in_coop: bool, furthest: Option<f32>, under_way: bool) -> Rule {
    match (in_coop, hosting) {
        (false, _) => Rule::Free,
        (true, _) if under_way => Rule::Free,
        // Whatever their own switch says: until 0.12.0 a friend could turn it off and play a story of their own.
        (true, false) => Rule::Stop,
        (true, true) => if !lock || furthest.is_none_or(|m| m <= WITH_M) { Rule::Free } else { Rule::Wait },
    }
}

/// Who the mission waits for: "Yani" or "Gosheto and Yani".
fn waits_for<'a>(others: impl Iterator<Item = (&'a str, f32)>) -> String {
    let away: Vec<&str> = others.filter(|(_, m)| *m > WITH_M).map(|(n, _)| n).collect();
    match away.split_last() {
        None => "your partner".into(),
        Some((one, [])) => (*one).into(),
        Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
    }
}

struct Known {
    script: Script,
    mission: bool,
    free: bool,
    /// It is held; what its turn said before.
    held: Option<u32>,
}

#[derive(Default)]
pub(super) struct Scripts {
    seen: BTreeMap<u32, Known>,
    /// By name: when it was taken down.
    stopped: BTreeMap<u32, Vec<Instant>>,
    flag_since: Option<Instant>,
    said: Option<Instant>,
    /// The friend's game: a mission it had begun was taken down, its flag may still be up.
    clean_up: Option<Instant>,
    /// The mission controller made to pass its mission, how far putting it back has come, and since when.
    skipping: Option<(usize, bool, Instant)>,
}

impl Scripts {
    /// A mission of this very game is on, not one that waits.
    pub(super) fn own_mission(&self) -> bool {
        coop::mission_flag_active() && !self.waiting() && self.seen.values().any(|k| k.mission && k.free)
    }

    /// A mission waits for the friend.
    pub(super) fn waiting(&self) -> bool {
        self.seen.values().any(|k| k.held.is_some())
    }
}

/// Every script thread that runs now.
pub(super) fn running() -> Vec<Script> {
    let mut out = Vec::new();
    // SAFETY: the game's own table of script threads (verified sites); every pointer is checked before use.
    unsafe {
        let n = engine::rd::<u16>(viper_rt::link::game_addr(g::SCRIPT_THREAD_COUNT)) as usize;
        let table = engine::rd::<usize>(viper_rt::link::game_addr(g::SCRIPT_THREADS));
        if !crate::game::mem::ptr_ok(table) {
            return out;
        }
        for i in 0..n.min(1024) {
            let at = crate::game::mem::read::<usize>(table + 8 * i);
            if !crate::game::mem::ptr_ok(at) {
                continue;
            }
            let id = crate::game::mem::read::<u32>(at + st::ID);
            let state = crate::game::mem::read::<u8>(at + st::STATE);
            if id != 0 && st::STATE_LIVE.contains(&state) {
                out.push(Script { at, id, name: crate::game::mem::read::<u32>(at + st::NAME_HASH), state });
            }
        }
    }
    out
}

impl World {
    /// F8 "Skip this mission": the mission controller's own pass and clean-up, as VIper's trainer has it do that
    /// (`Game::skip_mission`): armed for a moment, then its code is put back, in two steps.
    fn skip_tick(&mut self, may: bool) {
        use viper_rt::script::{self as raw, SkipMissionStatus as Is};
        if let Some((code, disarmed, at)) = self.scripts.skipping {
            if !disarmed && at.elapsed() >= Duration::from_millis(150) {
                self.scripts.skipping = raw::disarm_skip_mission(code).then(|| (code, true, Instant::now()));
            } else if disarmed && at.elapsed() >= Duration::from_millis(50) {
                raw::restore_skip_mission(code);
                self.scripts.skipping = None;
            }
        }
        if !crate::game::COOP_SKIP_MISSION_REQ.swap(false, std::sync::atomic::Ordering::AcqRel) || self.scripts.skipping.is_some() {
            return;
        }
        let said = if !may {
            "Only the Story Host can skip a mission"
        } else if !self.scripts.own_mission() {
            "No mission is on: start one first, then skip it"
        } else {
            match raw::arm_skip_mission() {
                Is::Armed(code) => {
                    self.scripts.skipping = Some((code, false, Instant::now()));
                    "Mission skipped"
                }
                Is::AlreadyArmed => "Mission skipped",
                Is::NotInMission => "No mission is on: start one first, then skip it",
                Is::Mismatch => "This mission can't be skipped here",
            }
        };
        crate::core::worldlog::event("script", &format!("skip asked: {said}"));
        crate::game::notice(said.into());
    }

    /// Every game tick: a new mission script has to be met before its first step.
    pub(super) fn missions_tick(&mut self, local: usize, peers: &[Peer]) {
        let (role, flags) = coop::my_role_and_flags();
        let in_coop = role != revived_proto::coop_role::NONE;
        let hosting = in_coop && flags & revived_proto::coop_flags::STORY_HOST != 0;
        let lock = crate::game::COOP_LOCK_MISSIONS.load(Relaxed);
        // SAFETY: the live local ped (the caller's check).
        let here = unsafe { engine::position(local) };
        let friend = peers.iter().map(|p| p.at.distance(here)).max_by(f32::total_cmp);
        let flag = coop::mission_flag_active();
        // (The flag of a mission that waits: it isn't under way, however long it is up.)
        if flag && !self.scripts.waiting() {
            self.scripts.flag_since.get_or_insert_with(Instant::now);
        } else {
            self.scripts.flag_since = None;
        }

        let now = running();
        let gone: Vec<u32> = self.scripts.seen.keys().filter(|id| !now.iter().any(|s| s.id == **id)).copied().collect();
        for id in gone {
            if let Some(k) = self.scripts.seen.remove(&id) {
                crate::core::worldlog::event("script", &format!("- {id}:{:08x}", k.script.name));
            }
        }
        self.skip_tick(hosting || !in_coop);
        let mut say: Option<String> = None;
        for s in now {
            let on_for = self.scripts.flag_since.map(|t| t.elapsed());
            let under_way = on_for.is_some_and(|t| t >= UNDER_WAY) && self.scripts.own_mission();
            let what = rule(lock, hosting, in_coop, friend, under_way);
            let new = !self.scripts.seen.contains_key(&s.id);
            let k = self.scripts.seen.entry(s.id).or_insert_with(|| Known { script: s, mission: is_mission(&s), free: false, held: None });
            if new {
                // A mission this game was in before there was anybody to play with goes on.
                k.free = k.mission && what == Rule::Free;
                crate::core::worldlog::event("script", &format!("+ {}:{:08x}{}", s.id, s.name, if k.mission { format!(" mission {what:?} flag={flag} friend={friend:?}") } else { String::new() }));
            }
            if !k.mission || k.free && what != Rule::Stop {
                continue;
            }
            match what {
                Rule::Free => {
                    k.free = true;
                    if let Some(was) = k.held.take() {
                        hold(&s, false, was);
                        crate::core::worldlog::event("script", &format!("{}:{:08x} goes on", s.id, s.name));
                        self.scripts.said = None;
                    }
                }
                Rule::Wait => {
                    if k.held.is_none() {
                        k.held = Some(turn(&s)).filter(|t| *t != PASSED_OVER).or(Some(2));
                        hold(&s, true, 0);
                    }
                    // Said for as long as it waits: the game stands there and nothing else tells why.
                    if self.scripts.said.is_none_or(|t| t.elapsed() >= SAY_WAIT) {
                        self.scripts.said = Some(Instant::now());
                        let who = waits_for(peers.iter().map(|p| (p.name.as_str(), p.at.distance(here))));
                        crate::game::notice(format!("The mission waits for {who} (within {WITH_M:.0} m)"));
                    }
                }
                Rule::Stop => {
                    let often = self.scripts.stopped.entry(s.name).or_default();
                    often.retain(|t| t.elapsed() < OFTEN_IN);
                    if k.held.is_some() {
                        continue;
                    }
                    if often.len() >= OFTEN {
                        k.held = Some(turn(&s)).filter(|t| *t != PASSED_OVER).or(Some(2));
                        hold(&s, true, 0);
                    } else if stop(&s) {
                        often.push(Instant::now());
                        // (Marked, so that it isn't stopped again in the ticks until it is gone.)
                        k.held = Some(2);
                        k.free = false;
                        self.scripts.clean_up = Some(Instant::now());
                        if self.scripts.said.is_none_or(|t| t.elapsed() >= SAY_EVERY * 10) {
                            self.scripts.said = Some(Instant::now());
                            crate::game::notice("The Story Host starts the missions, you help".into());
                            say = Some("The Story Host starts the missions, you help in them. To lead: F8 -> Story Co-op -> Pass Story Host".into());
                        }
                    }
                }
            }
        }
        // The mission that was taken down had put its flag up; nobody else takes it down.
        if self.scripts.clean_up.is_some_and(|t| t.elapsed() >= Duration::from_secs(2)) {
            self.scripts.clean_up = None;
            self.objective_leftover();
            if flag && !self.scripts.own_mission() {
                coop::set_mission_flag_byte(0);
            }
        }
        if let Some(text) = say {
            announce(std::iter::once(text));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mission_begins_only_with_the_friend_there() {
        assert_eq!(rule(true, true, true, Some(300.0), false), Rule::Wait);
        assert_eq!(rule(true, true, true, Some(20.0), false), Rule::Free);
        assert_eq!(rule(true, true, true, None, false), Rule::Free, "nobody else is here");
        assert_eq!(rule(true, true, true, Some(300.0), true), Rule::Free, "a mission that is on is never held");
        assert_eq!(rule(false, true, true, Some(300.0), false), Rule::Free, "the host switched it off");
    }

    #[test]
    fn the_host_is_told_who_is_missing() {
        assert_eq!(waits_for([("Gosheto", 10.0), ("Yani", 90.0)].into_iter()), "Yani");
        assert_eq!(waits_for([("Gosheto", 70.0), ("Yani", 90.0)].into_iter()), "Gosheto and Yani");
    }

    #[test]
    fn the_friends_game_begins_none() {
        assert_eq!(rule(true, false, true, Some(5.0), false), Rule::Stop);
        assert_eq!(rule(true, false, true, Some(5.0), true), Rule::Free, "one they were in before they came goes on");
        assert_eq!(rule(false, false, true, Some(5.0), false), Rule::Stop, "whatever their own switch says");
        assert_eq!(rule(true, false, false, None, false), Rule::Free, "single player");
    }
}
