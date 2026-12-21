//! Cutscenes on both screens. The Story Host's mission plays one; the friend's game, which runs no mission, is told which,
//! where and how far it is, and plays the same one from its own files.
//!
//! - It is made, loaded, placed, started and let go of as the game's own code does it ([`sites`]), as one of the game's
//!   own scenes, not a script's: there is no script here that would hear of it.
//! - The people in it are the scene's own. The host's actors, who stand about here as copies of the mission's people, are
//!   hidden meanwhile.
//! - **A crash guard.** This is the one feature that asks much of the friend's game. Before a scene is made its name goes
//!   into a file, and out again afterwards. Found there at the next start, the game went down with it, and that scene is
//!   never played here again (`story-coop-skipped-scenes.txt`; delete the file to try again).
//!
//! **Skipping.** The host's own skip button works as ever, and the friend's scene ends with the host's. Either player can
//! also vote (hold Enter, or A / Cross); when both have, the host's game skips the scene itself, if it allows that now.

use super::sites::{self, call, SceneHandle, SceneOrder};
use super::*;
use crate::core::worldlog::{self, server_us};
use crate::game::mem;
use revived_proto::Scene;
use std::path::PathBuf;

const N_IS_CONTROL_PRESSED: u64 = 0x6A8D_A5B5_0C5D_E432;
const LOOK_EVERY: Duration = Duration::from_millis(150);
/// The host says again how far it is.
const AGAIN: Duration = Duration::from_secs(2);
/// A cutscene can be gone for a moment between two parts of it.
const GONE_AFTER: Duration = Duration::from_millis(600);
const LOAD_FOR: Duration = Duration::from_secs(25);
/// Further from the host's place in it than this, it jumps there.
const OFF_S: f32 = 0.8;
/// Without word from the host it isn't taken to have gone on for longer than this (they paused, or the link hangs).
const UNHEARD_US: u64 = 5_000_000;
const HOLD_TO_VOTE: Duration = Duration::from_millis(600);
/// People this near to the scene are the host's actors.
const STAGE_M: f32 = 45.0;
/// One of the game's own scenes ([`SceneOrder::kind`]).
const GAMES_OWN: u32 = 10;

const SKIPPED_FILE: &str = "story-coop-skipped-scenes.txt";
const PLAYING_FILE: &str = "story-coop-playing-scene.txt";

#[derive(Default)]
pub(super) struct Scenes {
    last: Option<Instant>,
    /// As the host: what was said last, when, and since when there is none.
    told: Option<Scene>,
    told_at: Option<Instant>,
    gone_since: Option<Instant>,
    /// As the friend: what the host plays, what plays here, the one tried last (each is tried once each time the host
    /// plays it), and those that took the game down.
    want: Option<Scene>,
    playing: Option<Playing>,
    tried: u32,
    refused: BTreeSet<u32>,
    guard_read: bool,
    /// Who we hid, to be shown again.
    hidden: Vec<(usize, u32)>,
    /// The scene each side wants to skip, and since when our button is held.
    my_vote: u32,
    their_vote: u32,
    /// As the host: when the game was last asked to skip it.
    skipped_at: Option<Instant>,
    held_since: Option<Instant>,
}

struct Playing {
    handle: SceneHandle,
    name: u32,
    since: Instant,
    started: bool,
    looked: Instant,
}

/// Where in the scene the host is now.
fn host_at_s(s: &Scene, server: Option<u64>) -> f32 {
    let gone = server.map_or(0, |now| now.saturating_sub(s.at_us).min(UNHEARD_US));
    s.pos_ms as f32 / 1000.0 + gone as f32 / 1e6
}

/// The scene's place as the game takes it: three rows of a turn, then the place.
fn matrix(rot: [f32; 4], at: [f32; 3]) -> [f32; 16] {
    let [x, y, z, w] = rot;
    [
        1.0 - 2.0 * (y * y + z * z), 2.0 * (x * y + z * w), 2.0 * (x * z - y * w), 0.0,
        2.0 * (x * y - z * w), 1.0 - 2.0 * (x * x + z * z), 2.0 * (y * z + x * w), 0.0,
        2.0 * (x * z + y * w), 2.0 * (y * z - x * w), 1.0 - 2.0 * (x * x + y * y), 0.0,
        at[0], at[1], at[2], 0.0,
    ]
}

/// The names of the scenes in a guard file, one `%08x` per line.
fn names_in(text: &str) -> BTreeSet<u32> {
    text.lines().filter_map(|l| u32::from_str_radix(l.trim(), 16).ok()).filter(|n| *n != 0).collect()
}

fn guard_file(name: &str) -> Option<PathBuf> {
    Some(worldlog::folder()?.join(name))
}

#[repr(C, align(16))]
struct Aligned<T>(T);

/// What the game says of the scene `id`; `None` when it has no such scene.
///
/// # Safety
/// [`sites::SCENE_OK`], on the thread that runs the game's logic.
unsafe fn describe(id: u32) -> Option<Scene> {
    let h = handle(id);
    let mut ptr = 0usize;
    call!(sites::SCENE_FIND, fn(*mut usize, u32, u8), &mut ptr, id, 1);
    if !mem::ptr_ok(ptr) {
        return None;
    }
    let name = mem::read::<u32>(ptr + sites::SCENE_NAME);
    let mut place = Aligned([0f32; 12]);
    call!(sites::SCENE_GET_ORIGIN, fn(*const SceneHandle, *mut [f32; 12]), &h, &mut place.0);
    let at = mem::packed_position(place.0.as_ptr() as usize + 16);
    let pos = call!(sites::SCENE_TIME, fn(*const SceneHandle) -> f32, &h);
    let s = Scene {
        name,
        guid: mem::read::<u64>(ptr + sites::SCENE_GUID),
        flags: mem::read::<u64>(ptr + sites::SCENE_FLAGS),
        list: mem::read::<u32>(ptr + sites::SCENE_LIST),
        pos_ms: if pos.is_finite() { (pos.clamp(0.0, 3_500.0) * 1000.0) as u32 } else { 0 },
        at_us: server_us().unwrap_or(0),
        rot: [place.0[0], place.0[1], place.0[2], place.0[3]],
        at: [at[0] as f32, at[1] as f32, at[2] as f32],
        can_skip: call!(sites::SCENE_CAN_SKIP, fn(*const SceneHandle) -> u8, &h) != 0,
    };
    (name != 0 && Story::Scene(s).is_sane()).then_some(s)
}

fn handle(id: u32) -> SceneHandle {
    SceneHandle { class: viper_rt::link::game_addr(sites::SCENE_HANDLE_CLASS as u32), id, ..Default::default() }
}

/// The host's scene is another one, or another can-skip: told at once. The rest goes with the regular word.
fn is_news(told: Option<&Scene>, now: Option<&Scene>) -> bool {
    told.map(|s| (s.name, s.can_skip)) != now.map(|s| (s.name, s.can_skip))
}

/// Both votes stay: the game can refuse to skip at a moment, and a friend whose vote was forgotten with the try could
/// not vote again.
const SKIP_AGAIN: Duration = Duration::from_secs(1);

impl Scenes {
    pub(super) fn untold(&mut self) {
        (self.told, self.told_at) = (None, None);
    }

    pub(super) fn theirs(&mut self, s: Scene) {
        self.want = (s.name != 0).then_some(s);
        if self.want.is_none() {
            (self.my_vote, self.their_vote, self.tried) = (0, 0, 0);
        }
    }

    pub(super) fn their_vote(&mut self, name: u32, who: &str, hosting: bool) {
        let on = if hosting { self.told.map(|s| s.name) } else { self.want.map(|s| s.name) };
        if on != Some(name) || self.their_vote == name {
            return;
        }
        self.their_vote = name;
        if self.my_vote != name {
            announce(std::iter::once(format!("{who} wants to skip. Hold Enter (or A / Cross) to agree")));
        }
    }

    /// Scenes that took the game down with them before.
    fn read_guard(&mut self) {
        if self.guard_read {
            return;
        }
        // Not known yet: looked for again, and no scene is played before that.
        let (Some(skipped), Some(playing)) = (guard_file(SKIPPED_FILE), guard_file(PLAYING_FILE)) else { return };
        self.guard_read = true;
        self.refused = std::fs::read_to_string(&skipped).map(|t| names_in(&t)).unwrap_or_default();
        let crashed = std::fs::read_to_string(&playing).map(|t| names_in(&t)).unwrap_or_default();
        let _ = std::fs::remove_file(&playing);
        if crashed.is_empty() {
            return;
        }
        self.refused.extend(crashed);
        let text: String = self.refused.iter().map(|n| format!("{n:08x}\n")).collect();
        let _ = std::fs::write(skipped, text);
        announce(std::iter::once("The game closed during a shared cutscene last time: that one won't be shown here again".into()));
    }

    /// Lets go of the scene that plays here.
    fn end(&mut self, why: &str) {
        let Some(mut p) = self.playing.take() else { return };
        // SAFETY: our own handle; every one of these does nothing for a scene that is gone.
        unsafe {
            if p.started && call!(sites::SCENE_IS_FINISHED, fn(*const SceneHandle, u8) -> u8, &p.handle, 1) == 0 {
                call!(sites::SCENE_ABORT, fn(*const SceneHandle, u8, u8, u8, u8), &p.handle, 1, 0, 0, 0);
            }
            call!(sites::SCENE_LET_GO, fn(*mut SceneHandle), &mut p.handle);
        }
        if let Some(f) = guard_file(PLAYING_FILE) {
            let _ = std::fs::remove_file(f);
        }
        worldlog::event("cutscene", &format!("{:08x} over here: {why}", p.name));
    }

    /// Makes the host's scene here and has the game load it.
    fn begin(&mut self, s: &Scene) {
        self.tried = s.name;
        // Without the guard there is no shared cutscene.
        let Some(guard) = guard_file(PLAYING_FILE) else { return };
        if std::fs::write(&guard, format!("{:08x}\n", s.name)).is_err() {
            return;
        }
        let order = SceneOrder { name: s.name, guid: s.guid, flags: s.flags | 1, list: s.list, kind: GAMES_OWN, ..Default::default() };
        let mut h = handle(0);
        // SAFETY: as the game's own code makes one (fn 0x3077480): create, keep, load. Refused (id 0) when this game has
        // no such scene.
        unsafe {
            call!(sites::SCENE_CREATE, fn(*mut SceneHandle, *const SceneOrder), &mut h, &order);
            if h.id != 0 {
                call!(sites::SCENE_KEEP, fn(*const SceneHandle), &h);
                call!(sites::SCENE_LOAD, fn(*const SceneHandle), &h);
            }
        }
        worldlog::event("cutscene", &format!("{:08x} {}", s.name, if h.id != 0 { "loads here" } else { "refused here" }));
        if h.id == 0 {
            let _ = std::fs::remove_file(guard);
            return;
        }
        self.playing = Some(Playing { handle: h, name: s.name, since: Instant::now(), started: false, looked: Instant::now() });
    }

    /// The scene here goes along with the host's.
    fn go_along(&mut self, s: &Scene) {
        let Some(p) = &mut self.playing else { return };
        // SAFETY: our own handle, as in `end`.
        unsafe {
            let want = host_at_s(s, server_us());
            if !p.started {
                if call!(sites::SCENE_IS_LOADED, fn(*const SceneHandle) -> u8, &p.handle) != 0 {
                    let place = Aligned(matrix(s.rot, s.at));
                    call!(sites::SCENE_SET_ORIGIN, fn(*const SceneHandle, *const [f32; 16]), &p.handle, &place.0);
                    call!(sites::SCENE_START, fn(*const SceneHandle), &p.handle);
                    (p.started, p.looked) = (true, Instant::now());
                    let took = p.since.elapsed().as_millis();
                    worldlog::event("cutscene", &format!("{:08x} starts here after {took} ms, host at {want:.1} s", s.name));
                } else if p.since.elapsed() > LOAD_FOR {
                    self.end("took too long to load");
                }
                return;
            }
            if call!(sites::SCENE_IS_FINISHED, fn(*const SceneHandle, u8) -> u8, &p.handle, 1) != 0 {
                self.end("finished");
                return;
            }
            if p.looked.elapsed() < Duration::from_millis(500) {
                return;
            }
            p.looked = Instant::now();
            let is = call!(sites::SCENE_TIME, fn(*const SceneHandle) -> f32, &p.handle);
            if is.is_finite() && (is - want).abs() > OFF_S {
                call!(sites::SCENE_SEEK, fn(*const SceneHandle, f32, u8), &p.handle, want, 0);
            }
        }
    }
}

impl World {
    pub(super) fn scene_tick(&mut self, local: usize, hosting: bool, with_host: bool, others: bool) {
        if !sites::SCENE_OK.load(Relaxed) || !due(&mut self.together.scene.last, LOOK_EVERY) {
            return;
        }
        if hosting {
            self.together.scene.end("host now");
            self.together.scene.want = None;
            self.scene_tell();
        } else {
            let t = &mut self.together.scene;
            (t.told, t.told_at, t.gone_since) = (None, None, None);
            self.scene_show(local, with_host);
        }
        self.scene_hide(local);
        self.scene_vote(hosting, others);
    }

    /// The Story Host's side.
    fn scene_tell(&mut self) {
        // SAFETY: checked sites, on the game's logic thread.
        let now = unsafe {
            match call!(sites::SCENE_CURRENT, fn() -> u32,) {
                0 => None,
                id => describe(id),
            }
        };
        let t = &mut self.together.scene;
        if now.is_none() && t.told.is_some() && t.gone_since.get_or_insert_with(Instant::now).elapsed() < GONE_AFTER {
            return;
        }
        if now.is_some() {
            t.gone_since = None;
        }
        let again = now.is_some() && t.told_at.is_none_or(|a| a.elapsed() >= AGAIN);
        if !is_news(t.told.as_ref(), now.as_ref()) && !again {
            return;
        }
        if t.told.map(|s| s.name) != now.map(|s| s.name) {
            (t.my_vote, t.their_vote) = (0, 0);
            worldlog::event("cutscene", &format!("host plays {:08x}", now.map_or(0, |s| s.name)));
        }
        (t.told, t.told_at) = (now, Some(Instant::now()));
        crate::game::story_out(Story::Scene(now.unwrap_or_default()));
    }

    /// The friend's side.
    fn scene_show(&mut self, _local: usize, with_host: bool) {
        let on = crate::game::COOP_SHARED_SCENES.load(Relaxed);
        let t = &mut self.together.scene;
        t.read_guard();
        let Some(s) = t.want else {
            t.end("the host's is over");
            return;
        };
        if t.playing.as_ref().is_some_and(|p| p.name != s.name) {
            t.end("the host plays another");
        }
        if t.playing.is_some() {
            if on {
                t.go_along(&s);
            } else {
                t.end("switched off");
            }
            return;
        }
        // Not over a cutscene, a loading screen or a menu of our own, and not for somebody across the city.
        let busy = !INTERACTIVE.load(Relaxed) || unsafe { call!(sites::SCENE_CURRENT, fn() -> u32,) } != 0;
        if on && t.guard_read && with_host && !busy && t.tried != s.name && !t.refused.contains(&s.name) {
            t.begin(&s);
        }
    }

    /// While a scene plays here, the host's actors and the players' bodies are off the stage.
    fn scene_hide(&mut self, local: usize) {
        let stage = {
            let t = &self.together.scene;
            t.playing.as_ref().filter(|p| p.started).and(t.want).map(|s| Vec3::new(s.at[0], s.at[1], s.at[2]))
        };
        if stage.is_none() && self.together.scene.hidden.is_empty() {
            return;
        }
        let Some(n_vis) = self.native(N_SET_ENTITY_VISIBLE) else { return };
        let visible = |ped: usize, on: bool| unsafe {
            cmd::invoke(n_vis, Args::new().handle(Handle(engine::script_handle(ped))).bool(on), 0);
        };
        let Some(stage) = stage else {
            for (ped, slot) in std::mem::take(&mut self.together.scene.hidden) {
                if engine::Pool::Peds.slot_of(ped) == Some(slot) {
                    visible(ped, true);
                }
            }
            return;
        };
        let actors = self.amb_peds.values().map(|(a, ..)| a).chain(self.actors.values()).filter(|a| a.live()).map(|a| a.ptr);
        let peds: Vec<usize> = actors.chain([local]).collect();
        for ped in peds {
            let Some(slot) = engine::Pool::Peds.slot_of(ped) else { continue };
            // SAFETY: a live ped.
            if self.together.scene.hidden.contains(&(ped, slot)) || unsafe { engine::position(ped) }.distance(stage) > STAGE_M {
                continue;
            }
            visible(ped, false);
            self.together.scene.hidden.push((ped, slot));
        }
    }

    fn scene_vote(&mut self, hosting: bool, others: bool) {
        let t = &self.together.scene;
        let on = if hosting { t.told } else { t.want.filter(|_| t.playing.as_ref().is_some_and(|p| p.started)) };
        let Some(s) = on.filter(|_| others) else {
            self.together.scene.held_since = None;
            return;
        };
        let held = self.vote_button();
        let t = &mut self.together.scene;
        if !held {
            t.held_since = None;
        } else if t.my_vote != s.name && t.held_since.get_or_insert_with(Instant::now).elapsed() >= HOLD_TO_VOTE {
            t.my_vote = s.name;
            crate::game::story_out(Story::SkipVote { name: s.name });
            if t.their_vote != s.name {
                announce(std::iter::once("You voted to skip. Waiting for your partner...".into()));
            }
        }
        if hosting && t.my_vote == s.name && t.their_vote == s.name && s.can_skip && due(&mut t.skipped_at, SKIP_AGAIN) {
            // SAFETY: the scene on the screen; the game looks itself whether it may be skipped now.
            unsafe {
                let id = call!(sites::SCENE_CURRENT, fn() -> u32,);
                if id != 0 && describe(id).is_some_and(|now| now.name == s.name) {
                    call!(sites::SCENE_SKIP, fn(*const SceneHandle), &handle(id));
                    worldlog::event("cutscene", &format!("{:08x} skipped: both voted", s.name));
                }
            }
        }
    }

    /// Enter, or the button a controller runs and says yes with.
    fn vote_button(&mut self) -> bool {
        if crate::game::menu::key(0x0D) {
            return true;
        }
        static ACTIONS: OnceLock<[u32; 2]> = OnceLock::new();
        let actions = ACTIONS.get_or_init(|| ["INPUT_SPRINT", "INPUT_FRONTEND_ACCEPT"].map(viper_rt::hash::joaat));
        let Some(n) = self.native(N_IS_CONTROL_PRESSED) else { return false };
        // SAFETY: (i32 pad, u32 action) -> bool; an action the game doesn't know is not pressed.
        actions.iter().any(|a| unsafe { cmd::invoke(n, Args::new().i32(0).u32(*a), 1) }.bool())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_place_is_turned_as_the_game_turns_it() {
        let m = matrix([0.0, 0.0, 0.0, 1.0], [1.0, 2.0, 3.0]);
        assert_eq!(m, [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 1.0, 2.0, 3.0, 0.0]);
        // A quarter turn to the left, seen from above: right becomes north, forward becomes west.
        let q = std::f32::consts::FRAC_1_SQRT_2;
        let m = matrix([0.0, 0.0, q, q], [0.0; 3]);
        for (is, want) in m.iter().zip([0.0, 1.0, 0.0, 0.0, -1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0]) {
            assert!((is - want).abs() < 1e-6, "{m:?}");
        }
    }

    #[test]
    fn the_friend_is_as_far_as_the_host_but_not_ahead_of_a_silent_one() {
        let s = Scene { name: 1, pos_ms: 10_000, at_us: 1_000_000, ..Default::default() };
        assert_eq!(host_at_s(&s, Some(2_500_000)), 11.5);
        assert_eq!(host_at_s(&s, Some(60_000_000)), 15.0);
        assert_eq!(host_at_s(&s, None), 10.0);
    }

    #[test]
    fn a_new_scene_and_the_end_are_told_at_once() {
        let a = Scene { name: 1, ..Default::default() };
        assert!(is_news(None, Some(&a)));
        assert!(is_news(Some(&a), None));
        assert!(is_news(Some(&a), Some(&Scene { can_skip: true, ..a })));
        assert!(!is_news(Some(&a), Some(&Scene { pos_ms: 900, ..a })));
        assert!(!is_news(None, None));
    }

    #[test]
    fn guard_files_are_read_line_by_line() {
        assert_eq!(names_in("0000002a\r\nnot a name\n\nDEADBEEF\n00000000\n"), BTreeSet::from([42, 0xDEAD_BEEF]));
    }
}
