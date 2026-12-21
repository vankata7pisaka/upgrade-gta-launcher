//! A123: a recorder for sessions the tester plays by hand, to find out what the title changes when a player
//! does something (hat, glasses, mask up or down, crouch, smash a counter, take what is in it, a stash bag).
//! `record on` (test command) starts it; it writes `rec:` lines to the command log, only when something
//! changes, each with the wall clock the log adds. **F4** in the game window is the tester's marker: every
//! press writes `rec: MARK n` and a `state: label=mN` line (the runner takes a screenshot of both games on
//! those). What is read, four times a second:
//! - the player's outfit (items added and removed, asset references), once a second;
//! - stance and hands: ducking, aiming, in a vehicle, the item in hand, wanted level, health;
//! - objects within 14 m: appearing and disappearing (model, place), and per object whether the title calls
//!   it broken, its fragment health, whether it is fully looted, who is looting it;
//! - vehicles within 30 m whose alarm is on;
//! - the remote players' bodies' outfits as this game shows them (so the other game's log says what arrived).
//! Words, hashes and numbers only.

use super::*;

#[cfg(windows)]
#[link(name = "user32")]
extern "system" {
    fn GetAsyncKeyState(key: i32) -> i16;
}

const N_HAS_OBJECT_BEEN_BROKEN: u64 = 0xB633_BC1D_7540_48F3;
const N_GET_OBJECT_FRAGMENT_DAMAGE_HEALTH: u64 = 0x6472_FA69_4904_02F8;
const N_IS_ENTITY_FULLY_LOOTED: u64 = 0xFD17_A8A9_721B_E166;
const N_FIND_ENTITY_LOOTING_PED: u64 = 0x3197_B0F7_10D2_6128;
const N_IS_VEHICLE_ALARM_ACTIVATED: u64 = 0xBADB_A0A6_2170_658B;
const N_DOES_PICKUP_OBJECT_EXIST: u64 = 0x0825_515C_2610_4924;
const N_IS_PED_CURRENT_WEAPON_HOLSTERED: u64 = 0x272E_FAD1_4226_3DCA;
const N_IS_PED_USING_ACTION_MODE: u64 = 0x2F7A_08BA_FF18_CB97;
const N_GET_IS_TASK_ACTIVE: u64 = 0x3855_BEAA_4F89_FCCE;

#[derive(Clone, PartialEq)]
struct Obj {
    model: u32,
    at: [i32; 3],
    broken: bool,
    frag: i32,
    looted: bool,
    looter: bool,
    pickup: bool,
}

#[derive(Default)]
pub(super) struct Recorder {
    pub on: bool,
    last: Option<Instant>,
    outfit_at: Option<Instant>,
    outfit: Vec<[u32; 2]>,
    flags: String,
    objs: BTreeMap<(usize, u32), Obj>,
    alarms: BTreeSet<usize>,
    bodies: BTreeMap<u8, Vec<[u32; 2]>>,
    marks: u32,
    tasks_at: Option<Instant>,
    body_items: BTreeMap<u8, (u32, u32)>,
    npcs_at: Option<Instant>,
    copy_shots: u64,
    sync: [u64; 7],
    npcs: BTreeMap<(bool, u32), (u8, u8, u32, bool, bool)>,
    tasks: BTreeSet<u16>,
    key_down: bool,
}

fn diff(old: &[[u32; 2]], new: &[[u32; 2]]) -> String {
    let (o, _, or) = outfit_unpack(old);
    let (n, _, nr) = outfit_unpack(new);
    let f = |l: Vec<&[u32; 2]>| l.iter().map(|[h, v]| format!("{h:08x}:{v:08x}")).collect::<Vec<_>>().join(",");
    format!(
        "items {}->{} added=[{}] removed=[{}] refs=[{}]{}",
        o.len(),
        n.len(),
        f(n.iter().filter(|i| !o.contains(i)).collect()),
        f(o.iter().filter(|i| !n.contains(i)).collect()),
        nr.iter().map(|r| format!("{:08x}.{:08x}.{:08x}", r[0], r[1], r[2])).collect::<Vec<_>>().join(" "),
        if or != nr { " refs_changed" } else { "" }
    )
}

impl World {
    /// One pass of the recorder (see the module text). `local` is the live local ped.
    pub(super) fn record_tick(&mut self, local: usize, peers: &[Peer]) {
        if !self.rec.on {
            return;
        }
        // The marker key (F4), read every tick so a short press is not missed.
        #[cfg(windows)]
        {
            let down = unsafe { GetAsyncKeyState(0x73) } < 0;
            if down && !self.rec.key_down {
                self.rec.marks += 1;
                let n = self.rec.marks;
                // SAFETY: `local` is the live local ped.
                let s = unsafe { self.state_line(local, peers) };
                self.cmd.log.push(format!("rec: MARK {n}"));
                self.cmd.log.push(format!("state: label=m{n} {s}"));
                // What the people around us run at this moment (the tester marks what he sees them do: a
                // guard on his knees, a clerk in a corner): the title's NPCs here, and our copies of the
                // host's, six nearest each.
                for copies in [false, true] {
                    let mut lines = self.ped_scan(local, 6, copies);
                    lines.pop();
                    for l in lines {
                        self.cmd.log.push(format!("pedscan: label=m{n}{} {l}", if copies { "-copies" } else { "" }));
                    }
                }
                self.menu.log = Some(format!("mark {n}"));
            }
            self.rec.key_down = down;
        }
        if self.rec.last.is_some_and(|t| t.elapsed() < Duration::from_millis(250)) {
            return;
        }
        self.rec.last = Some(Instant::now());
        let mut out: Vec<String> = Vec::new();
        // SAFETY (whole pass): live pool entities only; every native used here checks what it reads (audited
        // against the exe: no component read without a test).
        unsafe {
            let me = engine::position(local);
            let hl = Handle(engine::script_handle(local));
            // Outfit, once a second.
            if self.rec.outfit_at.is_none_or(|t| t.elapsed() >= Duration::from_secs(1)) {
                self.rec.outfit_at = Some(Instant::now());
                let now = read_outfit(local).unwrap_or_default();
                if now != self.rec.outfit {
                    out.push(format!("rec: outfit {}", diff(&self.rec.outfit, &now)));
                    self.rec.outfit = now;
                }
                for (id, a) in self.actors.iter().filter(|(_, a)| a.live()) {
                    // What the body of another player really holds, next to what we mean it to hold.
                    let held = (held_item(a.ptr), a.weapon_shown);
                    if self.rec.body_items.get(id) != Some(&held) {
                        out.push(format!("rec: body#{id} item={:08x} meant={:08x} unarm_retries={} redressed={}", held.0, held.1, UNARM_RETRIES.load(Relaxed), BODIES_REDRESSED.load(Relaxed)));
                        self.rec.body_items.insert(*id, held);
                    }
                    let now = read_outfit(a.ptr).unwrap_or_default();
                    if self.rec.bodies.get(id) != Some(&now) {
                        out.push(format!("rec: body#{id} outfit {}", diff(self.rec.bodies.get(id).map_or(&[][..], |v| v), &now)));
                        self.rec.bodies.insert(*id, now);
                    }
                }
            }
            // Stance and hands.
            let ask = |w: &mut Self, n: u64| w.native(n).is_some_and(|n| cmd::invoke(n, Args::new().handle(hl), 1).bool());
            let (h, _) = engine::health_and_max(local);
            let flags = format!(
                "ducking={} aiming={} in_vehicle={} item={:08x} wanted={} health={:.0} cloth={:?}",
                ask(self, N_IS_PED_DUCKING),
                super::super::LOCAL_AIM.load(Relaxed) != 0,
                engine::ped_vehicle(local).is_some(),
                held_item(local),
                LOCAL_WANTED.load(Relaxed),
                (h / 10.0).round() * 10.0,
                ped_cloth(local),
            );
            let flags = format!("{flags} holstered={} action_mode={}", ask(self, N_IS_PED_CURRENT_WEAPON_HOLSTERED), ask(self, N_IS_PED_USING_ACTION_MODE));
            if flags != self.rec.flags {
                out.push(format!("rec: me {flags} at=({:.1},{:.1},{:.1})", me.x, me.y, me.z));
                self.rec.flags = flags;
            }
            // People near us, twice a second: our copies of the host's (what the host says: dead, down; what
            // the copy is here) and, when the people here are our own, each one's death state. c93-71 m26 and
            // c93-74 m5-6: a guard the host killed stood, or stood up again, on the other screen.
            if self.rec.npcs_at.is_none_or(|t| t.elapsed() >= Duration::from_millis(500)) {
                self.rec.npcs_at = Some(Instant::now());
                let mut now: BTreeMap<(bool, u32), (u8, u8, u32, bool, bool)> = BTreeMap::new();
                let n_cowering = self.native(N_IS_PED_COWERING);
                for (key, (a, e, _, _)) in self.amb_peds.iter().filter(|(_, (a, _, _, _))| a.live()) {
                    if engine::position(a.ptr).distance(me) <= 30.0 {
                        let host = (e.flags & revived_proto::ambient_flags::DEAD != 0) as u8;
                        // Bit 0 down, bit 1 cowering (host's report); bit 2: the copy cowers here.
                        let cowers = ped_has_tasks(a.ptr) && n_cowering.is_some_and(|n| cmd::invoke(n, Args::new().handle(Handle(engine::script_handle(a.ptr))), 1).bool());
                        // Bit 3: the host reports it intimidated; bit 4: the copy runs the intimidated task here.
                        let intim_here = ped_task_list(a.ptr).iter().any(|t| t.0 == TASK_TYPE_INTIMIDATED);
                        let cowers = cowers || ped_task_list(a.ptr).iter().any(|t| t.0 == TASK_TYPE_COWER && t.3);
                        let down = (ped_act(e).flags & act::DOWN != 0) as u8 | ((ped_act(e).flags & act::COWER != 0) as u8) << 1 | (cowers as u8) << 2 | ((ped_act(e).flags & act::SURRENDER != 0) as u8) << 3 | (intim_here as u8) << 4;
                        now.insert((true, *key as u32), (host, down, u32::from(engine::death_state(a.ptr)), ped_has_health(a.ptr), ped_has_tasks(a.ptr)));
                    }
                }
                let ours: Vec<usize> = self.actors.values().map(|a| a.ptr).chain(self.amb_peds.values().map(|(a, _, _, _)| a.ptr)).collect();
                for p in engine::Pool::Peds.live() {
                    if p == local || ours.contains(&p) || !crate::game::puppet::human_ped(p) || engine::position(p).distance(me) > 30.0 {
                        continue;
                    }
                    // Our own NPCs: bit 1 runs the cower task, bit 3 runs the intimidated task (what we report).
                    let tl = if ped_has_tasks(p) { ped_task_list(p) } else { Vec::new() };
                    let fear = (tl.iter().any(|t| t.0 == TASK_TYPE_COWER && t.3) as u8) << 1 | (tl.iter().any(|t| t.0 == TASK_TYPE_INTIMIDATED && t.3) as u8) << 3;
                    now.insert((false, engine::entity_id(p) & 0xffff), (0, fear, u32::from(engine::death_state(p)), ped_has_health(p), ped_has_tasks(p)));
                }
                for (k, v) in &now {
                    let old = self.rec.npcs.get(k);
                    // New people are only news when they are not plainly alive.
                    if old != Some(v) && (old.is_some() || v.0 != 0 || v.1 != 0 || v.2 != 0) {
                        let what = if k.0 { "copy" } else { "npc" };
                        out.push(format!(
                            "rec: {what} #{:04x} host_dead={} host_down={} death_state={} health_comp={} tasks_comp={} was={:?} copy_death_shots={}",
                            k.1, v.0, v.1, v.2, v.3, v.4, old.map(|o| (o.0, o.1, o.2)), COPY_DEATH_SHOTS.load(Relaxed)
                        ));
                    }
                }
                for k in self.rec.npcs.keys().filter(|k| !now.contains_key(k)) {
                    let o = self.rec.npcs[k];
                    if o.0 != 0 || o.1 != 0 || o.2 != 0 {
                        out.push(format!("rec: {} #{:04x} gone (was host_dead={} host_down={} death_state={})", if k.0 { "copy" } else { "npc" }, k.1, o.0, o.1, o.2));
                    }
                }
                self.rec.npcs = now;
                // Object sync counters, when they change.
                {
                    use objects::{OBJ_ALREADY, OBJ_APPLIED, OBJ_GAVE_UP, OBJ_IN, OBJ_SENT, OBJ_TRIES};
                    let c = [OBJ_SENT.load(Relaxed), OBJ_IN.load(Relaxed), OBJ_APPLIED.load(Relaxed), OBJ_ALREADY.load(Relaxed), OBJ_TRIES.load(Relaxed), OBJ_GAVE_UP.load(Relaxed), NPC_COWERS.load(Relaxed) + (NPC_SURRENDERS.load(Relaxed) << 32)];
                    if c != self.rec.sync {
                        out.push(format!("rec: objsync sent={} in={} applied={} already={} tries={} gave_up={} pending={} npc_cowers={} npc_surrenders={} intim_misses={}", c[0], c[1], c[2], c[3], c[4], c[5], self.objs.pending.len(), c[6] & 0xffff_ffff, c[6] >> 32, INTIM_MISSES.load(Relaxed)));
                        self.rec.sync = c;
                    }
                }
                if let Ok(mut n) = BODY_REF_NOTE.lock() {
                    if !n.is_empty() {
                        out.push(format!("rec: bodyref {}", n.trim()));
                        n.clear();
                    }
                }
                let shots = COPY_DEATH_SHOTS.load(Relaxed) + DOWNED_SHOTS.load(Relaxed);
                if shots != self.rec.copy_shots {
                    out.push(format!("rec: copy_death_shots={} downed_shots={}", COPY_DEATH_SHOTS.load(Relaxed), DOWNED_SHOTS.load(Relaxed)));
                    self.rec.copy_shots = shots;
                }
            }
            // The tasks the title runs on the player (c93-74: crouching, cover, peeking, the gun held behind
            // the back, melee and grabbing all left the flags above unchanged): which of the first 512 task
            // types are active, logged when the set changes, twice a second at most.
            if self.rec.tasks_at.is_none_or(|t| t.elapsed() >= Duration::from_millis(500)) {
                self.rec.tasks_at = Some(Instant::now());
                if let Some(n) = self.native(N_GET_IS_TASK_ACTIVE) {
                    let now: BTreeSet<u16> = (0..0x200u16).filter(|i| cmd::invoke(n, Args::new().handle(hl).i32(*i as i32), 1).bool()).collect();
                    if now != self.rec.tasks {
                        let f = |a: &BTreeSet<u16>, b: &BTreeSet<u16>| a.difference(b).map(|i| format!("{i:x}")).collect::<Vec<_>>().join(",");
                        out.push(format!("rec: tasks on=[{}] off=[{}] active={}", f(&now, &self.rec.tasks), f(&self.rec.tasks, &now), now.len()));
                        self.rec.tasks = now;
                    }
                }
            }
            // Objects near.
            let (n_broken, n_frag, n_looted, n_looter, n_pick) = (
                self.native(N_HAS_OBJECT_BEEN_BROKEN),
                self.native(N_GET_OBJECT_FRAGMENT_DAMAGE_HEALTH),
                self.native(N_IS_ENTITY_FULLY_LOOTED),
                self.native(N_FIND_ENTITY_LOOTING_PED),
                self.native(N_DOES_PICKUP_OBJECT_EXIST),
            );
            let mut seen: BTreeMap<(usize, u32), Obj> = BTreeMap::new();
            for p in engine::Pool::Objects.live() {
                if seen.len() >= 200 {
                    break;
                }
                let at = engine::position(p);
                if at.distance(me) > 14.0 {
                    continue;
                }
                let Some(generation) = engine::Pool::Objects.slot_of(p) else { continue };
                // Broken and looted are read from the object; a script handle (and the three commands that need
                // one) only for an object that is one or the other (c93-99/100-play: handles for every object
                // near the player filled the title's handle pool, see objects::obj_state).
                let bits = objects::obj_state(p);
                let (broken, looted) = (bits & objects::BROKEN != 0, bits & objects::LOOTED != 0);
                let _ = (n_broken, n_looted);
                let (frag, looter, pickup) = if broken || looted {
                    let ho = Handle(engine::script_handle(p));
                    (
                        n_frag.map_or(-1, |n| (cmd::invoke(n, Args::new().handle(ho).bool(true).bool(false), 1).f32() * 100.0) as i32),
                        n_looter.is_some_and(|n| cmd::invoke(n, Args::new().handle(ho), 1).u32() != 0),
                        n_pick.is_some_and(|n| cmd::invoke(n, Args::new().handle(ho), 1).bool()),
                    )
                } else {
                    (-1, false, false)
                };
                let o = Obj { model: engine::model_of(p) as u32, at: [(at.x * 2.0) as i32, (at.y * 2.0) as i32, (at.z * 2.0) as i32], broken, frag, looted, looter, pickup };
                seen.insert((p, generation), o);
            }
            let line = |tag: &str, k: &(usize, u32), o: &Obj| {
                format!(
                    "rec: obj {tag} #{:05x}.{} model={:08x} at=({:.1},{:.1},{:.1}) d={:.1} broken={} frag={} looted={} looter={} pickup={}",
                    engine::entity_id(k.0) & 0x1ffff,
                    k.1,
                    o.model,
                    o.at[0] as f32 / 2.0,
                    o.at[1] as f32 / 2.0,
                    o.at[2] as f32 / 2.0,
                    engine::position(k.0).distance(me),
                    o.broken,
                    o.frag,
                    o.looted,
                    o.looter,
                    o.pickup
                )
            };
            let first = self.rec.objs.is_empty();
            let (mut new, mut changed) = (0, 0);
            for (k, o) in &seen {
                match self.rec.objs.get(k) {
                    None => {
                        new += 1;
                        // The first pass and walking into a room list too many: only the nearest are named.
                        if !first && new <= 12 {
                            out.push(line("new", k, o));
                        }
                    }
                    Some(old) if old != o => {
                        changed += 1;
                        if changed <= 20 {
                            let moved = old.at != o.at;
                            let same_but_place = Obj { at: old.at, ..o.clone() } == *old;
                            // An object that only moves (carried, falling) is named once a second at most.
                            if !same_but_place || !moved || self.rec.outfit_at.is_some_and(|t| t.elapsed() < Duration::from_millis(260)) {
                                out.push(line(if same_but_place { "moved" } else { "changed" }, k, o));
                            }
                        }
                    }
                    _ => {}
                }
            }
            let gone: Vec<String> = self
                .rec
                .objs
                .iter()
                .filter(|(k, _)| !seen.contains_key(k) && engine::Pool::Objects.slot_of(k.0) != Some(k.1))
                .take(12)
                .map(|(k, o)| format!("rec: obj gone .{} model={:08x} at=({:.1},{:.1},{:.1}) broken={} looted={}", k.1, o.model, o.at[0] as f32 / 2.0, o.at[1] as f32 / 2.0, o.at[2] as f32 / 2.0, o.broken, o.looted))
                .collect();
            out.extend(gone);
            if first || new > 12 {
                out.push(format!("rec: objs within_14m={} new={new} (not all named)", seen.len()));
            }
            self.rec.objs = seen;
            // Vehicle alarms.
            if let Some(n) = self.native(N_IS_VEHICLE_ALARM_ACTIVATED) {
                let mut on: BTreeSet<usize> = BTreeSet::new();
                for v in engine::Pool::Vehicles.live() {
                    if engine::position(v).distance(me) < 12.0 && cmd::invoke(n, Args::new().handle(Handle(engine::script_handle(v))), 1).bool() {
                        on.insert(v);
                    }
                }
                if on != self.rec.alarms {
                    out.push(format!("rec: vehicle_alarms_on={} (was {})", on.len(), self.rec.alarms.len()));
                    self.rec.alarms = on;
                }
            }
        }
        self.cmd.log.extend(out);
    }
}
