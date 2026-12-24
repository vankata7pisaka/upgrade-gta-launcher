//! The mission's markers. The Story Host's game makes them from its mission script; the friend's runs no mission, so its
//! map was empty but for the host's own waypoint.
//!
//! Which of the markers are the mission's: those that were not there before the mission began, but for more of what the map
//! is full of anyway (shops). (Upgrade GT(a): until 0.10.0 only those that said a script holds them, which none does in this
//! version of the game: no marker ever reached the friend.)
//! What the friend's map has itself (same kind, same place) is not put there twice.
//!
//! **Where a mission can be begun** is the host's to say as well (0.12.0). The friend's game is as far in the story as it
//! was when it loaded, and nothing the host plays or skips takes its markers away: Gosheto still saw the start of a
//! mission that had been skipped. So the host tells those markers while no mission runs, and of its own the friend's map
//! shows only the ones the host has too. The rest is hidden, not removed, and comes back when nobody leads any more.

use super::*;
use crate::game::mem;
use revived_proto::{Mark, MAX_MARKS};
use std::collections::BTreeSet;
use viper_rt::{engine::gameui as ui, hash::joaat};

const N_GET_BLIP_COORDS: u64 = 0x6842_59FC_DFE3_CE68;
const LOOK_EVERY: Duration = Duration::from_millis(400);
/// The kinds of marker a mission begins at.
const STARTS: [u32; 5] = [
    joaat("BLIP_STYLE_MISSION"),
    joaat("BLIP_STYLE_MISSION_STORY"),
    joaat("BLIP_STYLE_MISSION_SIDE"),
    joaat("BLIP_STYLE_MISSION_HEIST"),
    joaat("BLIP_STYLE_MISSION_RADIUS"),
];
/// The look the game itself gives a marker nobody is to see.
const HIDDEN: u32 = joaat("BLIP_MODIFIER_HIDDEN");
/// A marker that moved less than this is where it was.
const MOVED_M: f32 = 1.0;
const SAME_PLACE_M: f32 = 4.0;
const AT_THE_START: Duration = Duration::from_secs(6);
/// How much of a marker is read at once.
const BLIP_BYTES: usize = 0x150;

#[derive(Default)]
pub(super) struct Marks {
    last: Option<Instant>,
    /// As the host: the markers there are while no mission runs, and since when; the ones that were there before the
    /// mission that runs now; and what was said last.
    idle: BTreeMap<u32, Instant>,
    before: Option<BTreeSet<u32>>,
    /// The looks the map was full of then (`crowd`).
    common: BTreeSet<u32>,
    told: Option<Vec<Mark>>,
    /// As the friend: what the host has, and what stands for it on our map.
    want: Option<Vec<Mark>>,
    shown: BTreeMap<u32, Shown>,
    /// The mission starts of our own map that we hid.
    hid: BTreeSet<u32>,
}

#[derive(Clone, Copy)]
struct Shown {
    blip: u32,
    mark: Mark,
}

/// A marker of this game.
struct Blip {
    id: u32,
    kind: u32,
    style: u32,
    radius: f32,
}

/// Every live marker of this game.
fn blips() -> Vec<Blip> {
    use g::{blip as b, pool as p};
    let mut out = Vec::new();
    let Some(pool) = mem::global_ptr(g::BLIP_POOL as usize) else { return out };
    // SAFETY: the pool the title allocates its markers from; every read fails softly.
    let (storage, stride, capacity, flags, live) = unsafe {
        (
            mem::read::<usize>(pool + p::STORAGE),
            mem::read::<u32>(pool + p::STRIDE) as usize,
            mem::read::<u32>(pool + p::CAPACITY) as usize,
            mem::read::<usize>(pool + p::FLAGS),
            mem::read::<u32>(pool + p::LIVE_MASK),
        )
    };
    if !mem::ptr_ok(storage) || !(BLIP_BYTES..=0x1000).contains(&stride) || capacity > 8192 || live == 0 {
        return out;
    }
    let mut slots = vec![0u8; capacity * 4];
    if !mem::read_into(flags, &mut slots) {
        return out;
    }
    let area = viper_rt::link::game_addr(g::BLIP_RADIUS_VTABLE);
    for (i, f) in slots.chunks_exact(4).enumerate() {
        if live & !u32::from_le_bytes([f[0], f[1], f[2], f[3]]) != 0 {
            continue;
        }
        let mut raw = [0u8; BLIP_BYTES];
        if !mem::read_into(storage + i * stride, &mut raw) {
            continue;
        }
        let u32_at = |o: usize| u32::from_le_bytes([raw[o], raw[o + 1], raw[o + 2], raw[o + 3]]);
        let ptr_at = |o: usize| u64::from_le_bytes(raw[o..o + 8].try_into().unwrap()) as usize;
        if raw[b::REMOVING] != 0 || u32_at(b::ID) == 0 || u32_at(b::TYPE) == 0 {
            continue;
        }
        let (kind, place) = (u32_at(b::TYPE), ptr_at(b::PROVIDER));
        if !mem::ptr_ok(place) {
            continue;
        }
        // SAFETY: the marker's own list of looks and its place; fail softly.
        let (style, radius) = unsafe {
            let looks = ptr_at(b::STYLES);
            let n = if mem::ptr_ok(looks & !7) { u32_at(b::STYLE_COUNT).min(8) as usize } else { 0 };
            let style = (0..n).map(|i| mem::read::<u32>(looks + 4 * i)).find(|s| *s != 0 && *s != kind).unwrap_or(0);
            let round = mem::read::<usize>(place) == area;
            (style, if round { mem::read::<f32>(place + b::RADIUS_EXTENT) } else { 0.0 })
        };
        out.push(Blip { id: u32_at(b::ID), kind, style, radius: if radius.is_finite() { radius.max(0.0) } else { 0.0 } });
    }
    out
}

/// The markers that have nothing to do with the mission that has just begun. Its script can make the first one a moment
/// before it says that it runs.
fn there_before(idle: &BTreeMap<u32, Instant>, now: Instant) -> BTreeSet<u32> {
    idle.iter().filter(|(_, since)| now.duration_since(**since) >= AT_THE_START).map(|(id, _)| *id).collect()
}

/// The kinds of marker the map has several of while no mission runs.
fn crowd(kinds: impl Iterator<Item = u32>) -> BTreeSet<u32> {
    let mut n: BTreeMap<u32, u32> = BTreeMap::new();
    kinds.for_each(|k| *n.entry(k).or_default() += 1);
    n.into_iter().filter(|(_, n)| *n >= 5).map(|(k, _)| k).collect()
}

/// Of our own map's mission starts, those the host's has not (`theirs`: what the host told).
fn not_the_hosts(own: &[(u32, [f32; 3])], theirs: &[Mark]) -> BTreeSet<u32> {
    let same = |at: [f32; 3]| theirs.iter().any(|m| STARTS.contains(&m.kind) && !far(m.at, at, SAME_PLACE_M));
    own.iter().filter(|(_, at)| !same(*at)).map(|(id, _)| *id).collect()
}

/// Worth telling: another set of markers, another look, or one that moved.
fn differs(a: &[Mark], b: &[Mark]) -> bool {
    a.len() != b.len()
        || a.iter().zip(b).any(|(a, b)| {
            (a.key, a.kind, a.style) != (b.key, b.kind, b.style) || (a.radius - b.radius).abs() > MOVED_M || far(a.at, b.at, MOVED_M)
        })
}

fn far(a: [f32; 3], b: [f32; 3], m: f32) -> bool {
    Vec3::new(a[0], a[1], a[2]).distance(Vec3::new(b[0], b[1], b[2])) > m
}

/// A moved area is made again (its place is fixed when it is made), and so is one that looks different now.
fn make_again(was: &Mark, now: &Mark) -> bool {
    (was.kind, was.style) != (now.kind, now.style) || (was.radius > 0.0) != (now.radius > 0.0) || (now.radius > 0.0 && differs(&[*was], &[*now]))
}

impl Marks {
    pub(super) fn theirs(&mut self, marks: Vec<Mark>) {
        self.want = Some(marks);
    }

    pub(super) fn untold(&mut self) {
        self.told = None;
    }

    fn take_off(&mut self, key: u32) {
        if let Some(s) = self.shown.remove(&key) {
            ui::remove_blip(s.blip);
        }
    }
}

impl World {
    /// Without a connection (`in_coop` false) the markers are still followed: forgotten, every marker a script holds
    /// was the mission's for a host who came back in the middle of one.
    pub(super) fn marks_tick(&mut self, hosting: bool, in_coop: bool) {
        if !crate::game::blips::ready() || !due(&mut self.together.marks.last, LOOK_EVERY) {
            return;
        }
        if hosting || !in_coop {
            self.marks_tell(hosting);
        } else {
            self.together.marks.told = None;
            self.together.marks.before = None;
            self.together.marks.idle.clear();
        }
        self.starts_hide(in_coop && !hosting);
        self.marks_show(hosting);
    }

    /// Where the marker is; `None` for one that is gone or nowhere.
    fn blip_at(&mut self, id: u32) -> Option<Vec3> {
        let coords = self.native(N_GET_BLIP_COORDS)?;
        // SAFETY: GET_BLIP_COORDS(id) -> Vector3; 0, 0, 0 for a marker that is gone.
        let at = unsafe { cmd::invoke(coords, Args::new().u32(id), 2) }.vec3();
        (at.is_finite() && (at.x.abs() >= 0.01 || at.y.abs() >= 0.01)).then_some(at)
    }

    /// The host's side while no mission runs: where one can be begun.
    fn starts(&mut self, all: &[Blip]) -> Vec<Mark> {
        let mut out = Vec::new();
        for b in all.iter().filter(|b| STARTS.contains(&b.kind)) {
            if self.blips.is_ours(b.id) || ui::blip_styles(b.id).contains(&HIDDEN) {
                continue;
            }
            if let Some(at) = self.blip_at(b.id) {
                out.push(Mark { key: b.id, kind: b.kind, style: 0, at: [at.x, at.y, at.z], radius: b.radius.min(20_000.0).floor() });
            }
        }
        out.sort_by_key(|m| m.key);
        out.truncate(MAX_MARKS);
        out
    }

    /// The friend's side: of our own mission starts only those the host has too. `led`: somebody else is the Story Host.
    fn starts_hide(&mut self, led: bool) {
        if ui::blip_mgr() == 0 {
            self.together.marks.hid.clear();
            return;
        }
        let theirs = if led { self.together.marks.want.clone() } else { None };
        let hide = match theirs {
            Some(theirs) => {
                let ours: Vec<u32> = self.together.marks.shown.values().map(|s| s.blip).collect();
                let own: Vec<u32> = blips().iter().filter(|b| STARTS.contains(&b.kind) && !ours.contains(&b.id)).map(|b| b.id).collect();
                let own: Vec<(u32, [f32; 3])> = own.into_iter().filter_map(|id| self.blip_at(id).map(|at| (id, [at.x, at.y, at.z]))).collect();
                not_the_hosts(&own, &theirs)
            }
            None => BTreeSet::new(),
        };
        let t = &mut self.together.marks;
        if hide != t.hid {
            crate::core::worldlog::event("marks", &format!("{} of our own mission starts are not the host's: hidden", hide.len()));
        }
        for id in t.hid.difference(&hide) {
            ui::set_blip_style(*id, HIDDEN, false);
        }
        for id in &hide {
            // (again whenever the game's own script gave the marker its looks anew)
            if !ui::blip_styles(*id).contains(&HIDDEN) {
                ui::set_blip_style(*id, HIDDEN, true);
            }
        }
        t.hid = hide;
    }

    /// The Story Host's side. `say`: there is somebody to tell.
    fn marks_tell(&mut self, say: bool) {
        let all = blips();
        if !coop::mission_flag_active() {
            let t = &mut self.together.marks;
            t.before = None;
            t.common = crowd(all.iter().map(|b| b.kind));
            t.idle.retain(|id, _| all.iter().any(|b| b.id == *id));
            for b in &all {
                t.idle.entry(b.id).or_insert_with(Instant::now);
            }
            if say {
                let starts = self.starts(&all);
                self.marks_say(starts);
            }
            return;
        }
        let t = &mut self.together.marks;
        if t.before.is_none() {
            t.before = Some(there_before(&t.idle, Instant::now()));
        }
        if !say {
            return;
        }
        let Some(coords) = self.native(N_GET_BLIP_COORDS) else { return };
        let waypoint = ui::waypoint_blip_type();
        let (before, t_common) = (self.together.marks.before.as_ref(), &self.together.marks.common);
        // What the game shows at the host's own feet (what they can pick up or do there) leads nobody anywhere.
        // SAFETY: the player's live ped.
        let me = unsafe { engine::position(engine::local_ped()) };
        let mut marks = Vec::new();
        for b in all {
            if t_common.contains(&b.kind) || Some(b.kind) == waypoint || self.blips.is_ours(b.id) || before.is_some_and(|s| s.contains(&b.id)) {
                continue;
            }
            // SAFETY: GET_BLIP_COORDS(id) -> Vector3; 0, 0, 0 for a marker that is gone.
            let at = unsafe { cmd::invoke(coords, Args::new().u32(b.id), 2) }.vec3();
            if !at.is_finite() || (at.x.abs() < 0.01 && at.y.abs() < 0.01) || at.distance(me) < 3.0 {
                continue;
            }
            marks.push(Mark { key: b.id, kind: b.kind, style: b.style, at: [at.x, at.y, at.z], radius: b.radius.min(20_000.0).floor() });
        }
        marks.sort_by_key(|m| m.key);
        marks.truncate(MAX_MARKS);
        self.marks_say(marks);
    }

    fn marks_say(&mut self, marks: Vec<Mark>) {
        let t = &mut self.together.marks;
        if crate::game::LOCAL_ID.load(Relaxed) != 0 && t.told.as_ref().is_none_or(|old| differs(old, &marks)) {
            crate::core::worldlog::event("marks", &format!("{} markers for the others", marks.len()));
            crate::game::story_out(Story::Marks(marks.clone()));
            t.told = Some(marks);
        }
    }

    /// For the test command `blips`: what is known of every marker.
    pub(crate) fn blips_dump(&mut self) -> Vec<String> {
        let Some(coords) = self.native(N_GET_BLIP_COORDS) else { return Vec::new() };
        let before = self.together.marks.before.clone();
        let idle = self.together.marks.idle.clone();
        let head = mem::global_ptr(g::BLIP_POOL as usize).map(|p| {
            let mut raw = [0u8; 96];
            let ok = mem::read_into(p, &mut raw);
            let words: Vec<String> = raw.chunks_exact(4).map(|w| format!("{:x}", u32::from_le_bytes(w.try_into().unwrap()))).collect();
            format!("blip-pool: {p:x} read={ok} usage={:?} {}", ui::blip_pool_usage(), words.join(" "))
        });
        blips()
            .into_iter()
            .map(|b| {
                // SAFETY: as in `marks_tell`.
                let at = unsafe { cmd::invoke(coords, Args::new().u32(b.id), 2) }.vec3();
                format!(
                    "blip: id={:08x} kind={:08x} style={:08x} radius={:.0} at=({:.1},{:.1},{:.1}) before={} idle_s={:?} ours={}",
                    b.id, b.kind, b.style, b.radius, at.x, at.y, at.z,
                    before.as_ref().is_some_and(|s| s.contains(&b.id)), idle.get(&b.id).map(|t| t.elapsed().as_secs()), self.blips.is_ours(b.id)
                )
            })
            .chain([head.unwrap_or_else(|| "blip-pool: none".into())])
            .collect()
    }

    /// The friend's side: one marker of ours for each of the host's.
    fn marks_show(&mut self, hosting: bool) {
        let t = &mut self.together.marks;
        if ui::blip_mgr() == 0 {
            t.shown.clear(); // loading: the game dropped its markers itself
            return;
        }
        let want = if hosting { Vec::new() } else { t.want.clone().unwrap_or_default() };
        let gone: Vec<u32> = t.shown.keys().filter(|k| !want.iter().any(|m| m.key == **k)).copied().collect();
        for key in gone {
            t.take_off(key);
        }
        t.shown.retain(|_, s| ui::blip_from_id(s.blip) != 0);
        if want.is_empty() {
            return;
        }
        let mut own: Option<Vec<Blip>> = None;
        for m in want {
            let t = &mut self.together.marks;
            if let Some(s) = t.shown.get_mut(&m.key) {
                if !make_again(&s.mark, &m) {
                    if far(s.mark.at, m.at, 0.2) && ui::move_point_blip(s.blip, Vec3::new(m.at[0], m.at[1], m.at[2])) {
                        s.mark.at = m.at;
                    }
                    continue;
                }
                t.take_off(m.key);
            }
            let ours: Vec<u32> = t.shown.values().map(|s| s.blip).collect();
            let own = own.get_or_insert_with(blips);
            if self.own_map_has(own, &ours, &m) || !ui::blip_types().contains(&m.kind) {
                continue;
            }
            let at = Vec3::new(m.at[0], m.at[1], m.at[2]);
            let made = if m.radius > 0.0 { ui::create_radius_blip(m.kind, at, m.radius) } else { ui::create_point_blip(m.kind, at) };
            if let Some(blip) = made {
                if m.style != 0 {
                    ui::set_blip_style(blip, m.style, true);
                }
                self.together.marks.shown.insert(m.key, Shown { blip, mark: m });
            }
        }
    }

    /// This game has the same marker itself, and it is none of those we put there.
    fn own_map_has(&mut self, own: &[Blip], ours: &[u32], m: &Mark) -> bool {
        let Some(coords) = self.native(N_GET_BLIP_COORDS) else { return false };
        own.iter().filter(|b| b.kind == m.kind && !ours.contains(&b.id)).any(|b| {
            // SAFETY: as in `marks_tell`.
            let at = unsafe { cmd::invoke(coords, Args::new().u32(b.id), 2) }.vec3();
            !far([at.x, at.y, at.z], m.at, SAME_PLACE_M)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mark(key: u32, x: f32) -> Mark {
        Mark { key, kind: 1, style: 0, at: [x, 0.0, 0.0], radius: 0.0 }
    }

    #[test]
    fn only_what_changed_is_told() {
        let was = [mark(1, 10.0), mark(2, 20.0)];
        assert!(!differs(&was, &was));
        assert!(!differs(&was, &[mark(1, 10.5), mark(2, 20.0)]), "a person shuffling about is no news");
        assert!(differs(&was, &[mark(1, 12.0), mark(2, 20.0)]));
        assert!(differs(&was, &was[..1]));
        assert!(differs(&was, &[Mark { style: 5, ..was[0] }, was[1]]));
    }

    #[test]
    fn a_marker_made_as_the_mission_begins_is_the_missions() {
        let t = Instant::now();
        let idle = BTreeMap::from([(1, t), (2, t + Duration::from_secs(59))]);
        assert_eq!(there_before(&idle, t + Duration::from_secs(60)), BTreeSet::from([1]));
    }

    #[test]
    fn a_shop_that_turns_up_during_a_mission_is_not_the_missions() {
        assert_eq!(crowd([7, 7, 3, 7, 7, 3, 7].into_iter()), BTreeSet::from([7]));
    }

    #[test]
    fn a_mission_the_host_has_done_is_no_start_for_the_friend() {
        let own = [(5, [10.0, 0.0, 0.0]), (6, [900.0, 0.0, 0.0])];
        let start = |x: f32| Mark { kind: STARTS[0], ..mark(1, x) };
        assert_eq!(not_the_hosts(&own, &[start(11.0)]), BTreeSet::from([6]));
        assert_eq!(not_the_hosts(&own, &[]), BTreeSet::from([5, 6]), "the host is on a mission, or has none to begin");
        assert_eq!(not_the_hosts(&own, &[mark(1, 10.0)]), BTreeSet::from([5, 6]), "a shop there is no mission");
        assert_eq!((STARTS[0], HIDDEN), (0x63b8_3205, 0xb946_aef0), "as seen in the game");
    }

    #[test]
    fn a_point_is_moved_and_an_area_made_again() {
        let area = Mark { radius: 50.0, ..mark(1, 0.0) };
        assert!(!make_again(&mark(1, 0.0), &mark(1, 90.0)));
        assert!(make_again(&area, &Mark { at: [90.0, 0.0, 0.0], ..area }));
        assert!(!make_again(&area, &area));
        assert!(make_again(&mark(1, 0.0), &area));
    }
}
