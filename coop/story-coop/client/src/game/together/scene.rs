//! Cutscenes on both screens. The Story Host's mission plays one; the friend's game, which runs no mission, is told which,
//! where and how far it is, and plays the same one from its own files.
//!
//! - It is made, loaded, placed, started and let go of as the game's own code does it ([`sites`]), as one of the game's
//!   own scenes, not a script's: there is no script here that would hear of it.
//! - **The people in it.** Some come with the scene. The leads don't: the mission puts its own into it by name, and here
//!   there is no mission. So the host says who they are ([`Part`]); here somebody just like them is made, dressed and put
//!   into the same places. Until 0.12.0 nobody did that, and the friend watched a scene without its people.
//!   All of them are kept from the sweep that clears our own world's people away near the host ([`Scenes::stage`]).
//! - The host's actors, who stand about here as copies of the mission's people, are hidden meanwhile.
//! - **A crash guard.** This is the one feature that asks much of the friend's game. Before a scene is made its name goes
//!   into a file, and out again afterwards. Found there at the next start, the game went down with it, and that scene is
//!   never played here again (`story-coop-skipped-scenes.txt`; delete the file to try again).
//!
//! **Skipping** is the Story Host's alone: their own skip button works as ever, and the friends' scene ends with it.

use super::sites::{self, call, SceneHandle, SceneOrder};
use super::*;
use crate::core::worldlog::{self, server_us};
use crate::game::mem;
use revived_proto::{Part, Scene};
use std::path::PathBuf;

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
/// People this near to the scene are the host's actors.
const STAGE_M: f32 = 45.0;
/// A loaded scene waits this long for its people to be made and dressed, then it starts as it is.
const PEOPLE_FOR: Duration = Duration::from_secs(5);
/// Those we made are deleted this long after the scene let go of them.
const GONE_IN: Duration = Duration::from_millis(700);
/// More than any mission puts into one scene.
const MAX_PARTS: usize = 16;
/// The list of the scenes the game shows while it loads the world. Every game has its own.
const LOADING_LIST: u32 = 0xff38_7e65;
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
    /// Whom of that scene the others know (names).
    told_parts: BTreeSet<u32>,
    gone_since: Option<Instant>,
    /// As the friend: what the host plays, what plays here, the one tried last (each is tried once each time the host
    /// plays it), and those that took the game down.
    want: Option<Scene>,
    /// Whom the mission put into it. (May come before the scene is told, and stays after its end.)
    parts: Vec<Part>,
    playing: Option<Playing>,
    tried: u32,
    refused: BTreeSet<u32>,
    guard_read: bool,
    /// Who we hid, to be shown again.
    hidden: Vec<(usize, u32)>,
    /// People of a scene that is over, and since when.
    gone: Vec<(Actor, Option<Instant>)>,
    /// Everybody and every car in the scene that plays here.
    pub(super) stage: Vec<usize>,
}

/// Somebody the mission put into the scene, as made here.
struct Member {
    name: u32,
    actor: Actor,
    /// The outfit they were dressed from: asked for, and there (or not to be had).
    whole: Option<([u32; 3], bool)>,
    since: Instant,
    /// In the scene.
    set: bool,
}

struct Playing {
    handle: SceneHandle,
    name: u32,
    since: Instant,
    /// Loaded since.
    ready: Option<Instant>,
    started: bool,
    looked: Instant,
    cast: Vec<Member>,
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

/// The scene with this id, if there is one.
///
/// # Safety
/// As [`describe`].
unsafe fn scene_at(id: u32) -> Option<usize> {
    let mut ptr = 0usize;
    call!(sites::SCENE_FIND, fn(*mut usize, u32, u8), &mut ptr, id, 1);
    mem::ptr_ok(ptr).then_some(ptr)
}

/// A person or a car of a scene.
struct Entry {
    name: u32,
    ent: usize,
    person: bool,
    /// The mission put it there.
    given: bool,
}

/// What an entry of a scene is ([`sites::PERSON`]...); 0 when it doesn't say. (Read, not called.)
///
/// # Safety
/// `e`: an entry of a live scene.
unsafe fn kind_of(e: usize) -> u32 {
    let image = viper_rt::link::game_addr(0)..viper_rt::link::game_addr(0x0b00_0000);
    let class = mem::read::<usize>(e);
    if !image.contains(&class) || !mem::ptr_ok(class) {
        return 0;
    }
    let says = mem::read::<usize>(class + sites::ENTRY_KIND);
    if !image.contains(&says) || mem::read::<u8>(says) != 0xb8 {
        return 0;
    }
    u32::from_le_bytes([1, 2, 3, 4].map(|i| mem::read::<u8>(says + i)))
}

/// The people and cars in the scene now.
///
/// # Safety
/// `scene` from [`scene_at`] this tick; on the thread that runs the game's logic.
unsafe fn entries(scene: usize) -> Vec<Entry> {
    let groups = mem::read::<u32>(scene + sites::SCENE_GROUPS) as usize;
    let table = mem::read::<usize>(scene + sites::SCENE_ENTRIES);
    if groups == 0 || groups > 256 || !mem::ptr_ok(table) {
        return Vec::new();
    }
    let mut found = Vec::new();
    for g in 0..groups {
        let group = table + g * sites::GROUP_SIZE;
        for i in (0..16).filter(|i| mem::read::<u8>(group + i) < 0x80) {
            let slot = group + 16 + 16 * i;
            let e = mem::read::<usize>(slot + 8);
            if !mem::ptr_ok(e) {
                continue;
            }
            let pool = match kind_of(e) {
                sites::PERSON => engine::Pool::Peds,
                sites::CAR => engine::Pool::Vehicles,
                _ => continue,
            };
            let ent = call!(sites::ENTITY_OF, fn(u32) -> usize, mem::read::<u32>(e + sites::ENTRY_WHO));
            if ent != 0 && pool.slot_of(ent).is_some() {
                let given = mem::read::<u32>(e + sites::ENTRY_GIVEN) == 2;
                found.push(Entry { name: mem::read::<u32>(slot), ent, person: matches!(pool, engine::Pool::Peds), given });
            }
        }
    }
    found
}

/// For the test command `cast`: who is in every cutscene loaded.
pub(in crate::game) fn cast_lines() -> Vec<String> {
    let mut out = Vec::new();
    if !sites::SCENE_OK.load(Relaxed) {
        return out;
    }
    // SAFETY: checked sites, on the game's logic thread.
    unsafe {
        let current = call!(sites::SCENE_CURRENT, fn() -> u32,);
        for s in engine::anim_scenes().iter().filter(|s| s.def_flags & 0x44 != 0 || s.id == current) {
            out.push(format!("cast: scene {:08x} id={} current={current} state={} time={:.1}/{:.1}", s.name_hash, s.id, s.state, s.time, s.duration));
            for e in scene_at(s.id).map(|x| entries(x)).unwrap_or_default() {
                let at = engine::position(e.ent);
                let what = if e.person { "person" } else { "car" };
                out.push(format!("cast:   {:08x} {what} {:08x} given={} at=({:.1},{:.1},{:.1})", e.name, engine::model_of(e.ent) as u32, e.given, at.x, at.y, at.z));
            }
        }
    }
    out
}

/// What the game says of the scene `id`; `None` when it has no such scene.
///
/// # Safety
/// [`sites::SCENE_OK`], on the thread that runs the game's logic.
unsafe fn describe(id: u32) -> Option<Scene> {
    let h = handle(id);
    let ptr = scene_at(id)?;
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
        people: 0,
    };
    (name != 0 && s.list != LOADING_LIST && Story::Scene(s).is_sane()).then_some(s)
}

fn handle(id: u32) -> SceneHandle {
    SceneHandle { class: viper_rt::link::game_addr(sites::SCENE_HANDLE_CLASS as u32), id, ..Default::default() }
}

/// The host's scene is another one, has more people, or another can-skip: told at once. The rest goes with the regular word.
fn is_news(told: Option<&Scene>, now: Option<&Scene>) -> bool {
    let what = |s: &Scene| (s.name, s.can_skip, s.people);
    told.map(what) != now.map(what)
}

/// The word about somebody in a scene: in place of an older one, and the last scene's people go.
fn part_heard(parts: &mut Vec<Part>, p: Part) {
    parts.retain(|q| q.scene == p.scene && q.name != p.name);
    if parts.len() < MAX_PARTS {
        parts.push(p);
    }
}

impl Scenes {
    /// A scene plays here, ours or the host's.
    pub(super) fn plays(&self) -> bool {
        self.told.is_some() || self.playing.as_ref().is_some_and(|p| p.started)
    }

    pub(super) fn untold(&mut self) {
        (self.told, self.told_at) = (None, None);
        self.told_parts.clear();
    }

    pub(super) fn theirs_too(&mut self, p: Part) {
        part_heard(&mut self.parts, p);
    }

    pub(super) fn theirs(&mut self, s: Scene) {
        self.want = (s.name != 0).then_some(s);
        if self.want.is_none() {
            self.tried = 0;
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
        self.gone.extend(p.cast.drain(..).map(|m| (m.actor, None)));
        self.stage.clear();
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
        let now = Instant::now();
        self.playing = Some(Playing { handle: h, name: s.name, since: now, ready: None, started: false, looked: now, cast: Vec::new() });
    }

    /// The scene here goes along with the host's. `true`: loaded, and its people are there (or late): it can begin.
    fn go_along(&mut self, s: &Scene) -> bool {
        let Some(p) = &mut self.playing else { return false };
        // SAFETY: our own handle, as in `end`.
        unsafe {
            let want = host_at_s(s, server_us());
            if !p.started {
                if call!(sites::SCENE_IS_LOADED, fn(*const SceneHandle) -> u8, &p.handle) != 0 {
                    let there = p.cast.iter().filter(|m| m.actor.dressed).count();
                    return there >= usize::from(s.people) || p.ready.get_or_insert_with(Instant::now).elapsed() > PEOPLE_FOR;
                } else if p.since.elapsed() > LOAD_FOR {
                    self.end("took too long to load");
                }
                return false;
            }
            if call!(sites::SCENE_IS_FINISHED, fn(*const SceneHandle, u8) -> u8, &p.handle, 1) != 0 {
                self.end("finished");
                return false;
            }
            if p.looked.elapsed() < Duration::from_millis(500) {
                return false;
            }
            p.looked = Instant::now();
            let is = call!(sites::SCENE_TIME, fn(*const SceneHandle) -> f32, &p.handle);
            if is.is_finite() && (is - want).abs() > OFF_S {
                call!(sites::SCENE_SEEK, fn(*const SceneHandle, f32, u8), &p.handle, want, 0);
            }
        }
        false
    }

    /// Puts those who aren't in the scene yet into their places.
    fn take_places(&mut self) {
        let Some(p) = &mut self.playing else { return };
        for m in p.cast.iter_mut().filter(|m| !m.set && m.actor.live()) {
            m.set = true;
            // SAFETY: our own scene and a live ped, handed over as the script command does it.
            unsafe { call!(sites::SCENE_SET_PERSON, fn(*const SceneHandle, u32, usize, u8, usize) -> u32, &p.handle, m.name, m.actor.ptr, 0, 0) };
        }
    }

    /// The curtain goes up.
    fn start(&mut self, s: &Scene) {
        let Some(p) = &mut self.playing else { return };
        let want = host_at_s(s, server_us());
        // SAFETY: our own handle, as in `end`.
        unsafe {
            let place = Aligned(matrix(s.rot, s.at));
            call!(sites::SCENE_SET_ORIGIN, fn(*const SceneHandle, *const [f32; 16]), &p.handle, &place.0);
        }
        self.take_places();
        let Some(p) = &mut self.playing else { return };
        // SAFETY: as above.
        unsafe { call!(sites::SCENE_START, fn(*const SceneHandle), &p.handle) };
        (p.started, p.looked) = (true, Instant::now());
        let (took, people) = (p.since.elapsed().as_millis(), p.cast.iter().filter(|m| m.actor.dressed).count());
        worldlog::event("cutscene", &format!("{:08x} starts here after {took} ms, host at {want:.1} s, {people} of {} people", s.name, s.people));
    }

    /// Who is in the scene that plays here now: those we made, and those that came with it.
    fn look_at_stage(&mut self) {
        let Some(p) = &self.playing else { return };
        let mut on: Vec<usize> = p.cast.iter().map(|m| m.actor.ptr).collect();
        // SAFETY: our own scene's id, on the game's logic thread.
        unsafe {
            if let Some(scene) = scene_at(p.handle.id) {
                on.extend(entries(scene).iter().map(|e| e.ent));
            }
        }
        on.sort_unstable();
        on.dedup();
        self.stage = on;
    }
}

impl World {
    pub(super) fn scene_tick(&mut self, local: usize, hosting: bool, with_host: bool) {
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
            t.told_parts.clear();
            self.scene_show(local, with_host);
        }
        self.scene_clear_up();
        self.scene_hide(local);
    }

    /// The Story Host's side.
    fn scene_tell(&mut self) {
        // SAFETY: checked sites, on the game's logic thread.
        let (mut now, given) = unsafe {
            match call!(sites::SCENE_CURRENT, fn() -> u32,) {
                0 => (None, Vec::new()),
                id => {
                    let mut given = scene_at(id).map(|s| entries(s)).unwrap_or_default();
                    given.retain(|e| e.given);
                    (describe(id), given)
                }
            }
        };
        let t = &mut self.together.scene;
        if let Some(s) = &mut now {
            s.people = given.iter().filter(|e| e.person).count().min(MAX_PARTS) as u8;
            if t.told.map(|t| t.name) != Some(s.name) {
                t.told_parts.clear();
            }
            // Before the scene itself, so that they can be made while it loads.
            for e in given.iter().filter(|e| t.told_parts.insert(e.name)) {
                // SAFETY: a live ped or car of its pool, read this tick.
                let model = unsafe { engine::model_of(e.ent) } as u32;
                if !e.person {
                    // (Not shown to the others so far: written down to learn which scenes need it.)
                    worldlog::event("cutscene", &format!("{:08x} has the car {model:08x} as {:08x}", s.name, e.name));
                    continue;
                }
                // SAFETY: as above.
                let items = unsafe { read_outfit(e.ent) }.unwrap_or_default();
                worldlog::event("cutscene", &format!("{:08x} has {model:08x} as {:08x}, {} items", s.name, e.name, items.len()));
                crate::game::story_out(Story::Part(Part { scene: s.name, name: e.name, model, items }));
            }
        }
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
            worldlog::event("cutscene", &format!("host plays {:08x} {now:?}", now.map_or(0, |s| s.name)));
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
            if !on {
                t.end("switched off");
                return;
            }
            self.scene_people(&s);
            let t = &mut self.together.scene;
            if t.go_along(&s) {
                let made: Vec<usize> = t.playing.iter().flat_map(|p| &p.cast).filter(|m| m.actor.live()).map(|m| m.actor.ptr).collect();
                for ped in made {
                    self.show_entity(ped, true);
                }
                self.together.scene.start(&s);
            }
            self.together.scene.look_at_stage();
            return;
        }
        // Not over a cutscene, a loading screen or a menu of our own, and not for somebody across the city.
        let busy = !INTERACTIVE.load(Relaxed) || unsafe { call!(sites::SCENE_CURRENT, fn() -> u32,) } != 0;
        if on && t.guard_read && with_host && !busy && t.tried != s.name && !t.refused.contains(&s.name) {
            t.begin(&s);
        }
    }

    /// Makes and dresses those the mission put into the host's scene.
    fn scene_people(&mut self, s: &Scene) {
        let Some(mut p) = self.together.scene.playing.take() else { return };
        let at = Vec3::new(s.at[0], s.at[1], s.at[2]);
        let missing: Vec<Part> =
            self.together.scene.parts.iter().filter(|q| q.scene == s.name && !p.cast.iter().any(|m| m.name == q.name)).cloned().collect();
        for part in missing {
            let Some(hash) = self.models.resolve(part.model) else { continue };
            let Some(id) = self.models.want(hash) else { continue };
            let ptr = engine::create_ped(id, at, 0.0);
            let Some(generation) = engine::Pool::Peds.slot_of(ptr).filter(|_| ptr != engine::local_ped()) else { continue };
            let mut actor = Actor::made(ptr, generation, at);
            // As for the copies of the host's people: an outfit of the game's own is put on whole, a list piece by piece.
            let whole = outfit_unpack(&part.items).2.into_iter().find(|r| r[2] & 0xf == 4);
            // SAFETY: the game's own call, as its script outfit request makes it.
            let whole = whole.filter(|r| unsafe { preset_stream(*r) }).map(|r| (r, false));
            if whole.is_none() {
                actor.stream_items(&part.items);
            }
            // Unseen and out of the way until the curtain goes up.
            self.show_entity(ptr, p.started);
            self.together.scene.stage.push(ptr);
            p.cast.push(Member { name: part.name, actor, whole, since: Instant::now(), set: false });
        }
        for m in p.cast.iter_mut().filter(|m| m.actor.live()) {
            match &mut m.whole {
                Some((r, done @ false)) => {
                    let (lo, hi) = (r[0] as u64 | (r[1] as u64) << 32, r[2] as u64);
                    // SAFETY: a live ped of ours; both commands as `Actor::dress` uses them.
                    unsafe {
                        if cmd::call(&g::OUTFIT_REQUEST_IS_LOADED, Args::new().u64(lo).u64(hi), 1).bool() {
                            let ped = Handle(engine::script_handle(m.actor.ptr));
                            m.actor.dressed = cmd::call(&g::PED_APPLY_OUTFIT_REQUEST, Args::new().handle(ped).u64(lo).u64(hi).bool(false), 1).bool();
                            *done = true;
                        } else if m.since.elapsed() > Duration::from_secs(15) {
                            *done = true;
                        }
                    }
                }
                Some(_) => {}
                None => m.actor.dress(),
            }
        }
        let late = p.started && p.cast.iter().any(|m| !m.set);
        self.together.scene.playing = Some(p);
        if late {
            self.together.scene.take_places();
        }
    }

    /// Those of a scene that is over: out of sight at once, and gone when the scene surely has let go of them.
    fn scene_clear_up(&mut self) {
        let mut gone = std::mem::take(&mut self.together.scene.gone);
        gone.retain_mut(|(a, since)| {
            if a.live() {
                match since {
                    None => {
                        self.show_entity(a.ptr, false);
                        *since = Some(Instant::now());
                        return true;
                    }
                    Some(t) if t.elapsed() < GONE_IN => return true,
                    // SAFETY: a live ped that we made.
                    Some(_) => unsafe { engine::delete_ped(a.ptr) },
                }
            }
            a.release_outfit();
            false
        });
        self.together.scene.gone = gone;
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
        assert!(is_news(Some(&a), Some(&Scene { people: 2, ..a })), "somebody came into it");
        assert!(!is_news(None, None));
    }

    #[test]
    fn only_the_people_of_the_newest_scene_are_kept() {
        let part = |scene, name, model| Part { scene, name, model, items: Vec::new() };
        let mut parts = Vec::new();
        for p in [part(1, 7, 70), part(2, 8, 80), part(2, 9, 90), part(2, 8, 81)] {
            part_heard(&mut parts, p);
        }
        assert_eq!(parts, [part(2, 9, 90), part(2, 8, 81)]);
        for n in 100..200 {
            part_heard(&mut parts, part(2, n, 1));
        }
        assert_eq!(parts.len(), MAX_PARTS);
    }

    #[test]
    fn guard_files_are_read_line_by_line() {
        assert_eq!(names_in("0000002a\r\nnot a name\n\nDEADBEEF\n00000000\n"), BTreeSet::from([42, 0xDEAD_BEEF]));
    }
}
