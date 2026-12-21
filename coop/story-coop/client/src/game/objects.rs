//! A123: objects of the world that break or get looted are the same for every player.
//!
//! The tester's smash-and-grab (c93-71/74): he broke the display cases of a jewellery store and took what
//! was in them; on the other player's game every case was whole and full, and could be robbed again. The
//! title keeps two states per object that say it all (the recorder's `rec: obj` lines): "has been broken"
//! and "fully looted".
//!
//! Every client watches the objects within [`NEAR_M`] of its player, [`EVERY_MS`] apart. One that turns
//! broken or looted here is reported (model hash, where it stands, state bits) through the server to
//! everyone else (`Event::WorldObject`), who give their own object of that model at that place the same
//! state: its fragments damaged (`_DAMAGE_OBJECT_FRAGMENT_BY_INDEX`, which c93-78-dry showed turns
//! "broken" on; `BREAK_ENTITY_GLASS` and a bullet did not) and `_SET_ENTITY_FULLY_LOOTED`. A report for
//! an object that is not loaded here waits until it is (the server also keeps them for late joiners).

use super::*;

const N_DAMAGE_OBJECT_FRAGMENT_BY_INDEX: u64 = 0x4064_66F5_5553_0CC3;
const N_SET_ENTITY_FULLY_LOOTED: u64 = 0x7001_6772_9430_A0C2;
const N_BREAK_ENTITY_GLASS: u64 = 0x091C_F70C_D19B_72E9;
const N_BREAK_ALL_OBJECT_FRAGMENT_BONES: u64 = 0xBE5A_A490_7B9D_41DC;

fn obj_bones_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("REVIVED_OBJ_BONES").is_ok_and(|v| v == "1"))
}

const NEAR_M: f32 = 22.0;
const EVERY_MS: u64 = 400;
/// The same object stands at the same place in every game; neighbours of one model can be 0.2 m apart.
const SAME_PLACE_M: f32 = 0.12;
pub(super) const BROKEN: u8 = 1;
pub(super) const LOOTED: u8 = 2;

pub(super) static OBJ_SENT: AtomicU64 = AtomicU64::new(0);
pub(super) static OBJ_IN: AtomicU64 = AtomicU64::new(0);
pub(super) static OBJ_APPLIED: AtomicU64 = AtomicU64::new(0);
pub(super) static OBJ_ALREADY: AtomicU64 = AtomicU64::new(0);
pub(super) static OBJ_TRIES: AtomicU64 = AtomicU64::new(0);
pub(super) static OBJ_GAVE_UP: AtomicU64 = AtomicU64::new(0);
/// Objects looked at in the last pass, and the longest pass so far in microseconds.
pub(super) static OBJ_SCANNED: AtomicU64 = AtomicU64::new(0);
pub(super) static OBJ_PASS_US_MAX: AtomicU64 = AtomicU64::new(0);

/// An object's state bits read from the object itself, as the two script commands read them
/// (`HAS_OBJECT_BEEN_BROKEN`, fn 0x4C1EB80: bit 1 of the dword at +0xB0; `_IS_ENTITY_FULLY_LOOTED`,
/// fn 0x3C2C6D0: bit 0 of the byte at +0xEE), without a script handle.
///
/// c93-99-play and c93-100-play (the tester walking and driving, 0.0.70): game 1 stopped in the title's own
/// trap at image+0xD3BBEF, both times under the title's entity-to-handle function (fn 0x2A6520, the one
/// `engine::script_handle` calls), from two different callers of the title's own: the pool its handle
/// objects come from was full. This pass had asked for a handle for every object within 22 m, 2.5 times a
/// second, and the recorder for every object within 14 m: a new few hundred with every street. A handle is
/// now only made for an object a report is applied to.
///
/// # Safety
/// `o` must be a live object of the title's object pool.
pub(super) unsafe fn obj_state(o: usize) -> u8 {
    ((crate::game::mem::read::<u32>(o + 0xB0) & 2 != 0) as u8) * BROKEN | (crate::game::mem::read::<u8>(o + 0xEE) & 1) * LOOTED
}

#[derive(Default)]
pub(super) struct ObjSync {
    last: Option<Instant>,
    /// (object, pool generation) -> state bits as last seen here.
    seen: BTreeMap<(usize, u32), u8>,
    /// Reports from other players whose object is not loaded here yet: (model, place, bits, since).
    pub pending: Vec<(u32, [f32; 3], u8, Instant)>,
    /// Objects a report is being applied to: (last try, tries).
    tried: BTreeMap<(usize, u32), (Instant, u32)>,
    /// State bits other players' reports asked for, per object here.
    theirs: BTreeMap<(usize, u32), u8>,
    /// Where each object stood when it was first seen here. Reports name an object by its model and this
    /// place, and are matched against it: a necklace stand a player loots falls over (c93-106-dry: the
    /// host's stands lay on their sides), so where it lies when its state changes is not where the other
    /// game has it (the tester: "loot sync happens like a good 80% of the time"; 6 of 39 reports never
    /// found their object).
    origin: BTreeMap<(usize, u32), Vec3>,
}

fn sync_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("REVIVED_OBJECT_SYNC").map_or(true, |v| v != "0"))
}

impl World {
    pub(super) fn objects_tick(&mut self, local: usize) {
        if !sync_on() || local == 0 || self.objs.last.is_some_and(|t| t.elapsed() < Duration::from_millis(EVERY_MS)) {
            return;
        }
        self.objs.last = Some(Instant::now());
        if let Ok(mut q) = crate::game::OBJECTS_IN.lock() {
            for (model, pos, bits) in q.drain(..) {
                OBJ_IN.fetch_add(1, Relaxed);
                match self.objs.pending.iter_mut().find(|(m, p, _, _)| *m == model && *p == pos) {
                    Some(p) => p.2 |= bits,
                    None => self.objs.pending.push((model, pos, bits, Instant::now())),
                }
            }
        }
        // Reports wait half an hour at most for their object to load here.
        self.objs.pending.retain(|(_, _, _, since)| since.elapsed() < Duration::from_secs(1800));
        if self.objs.pending.len() > 2048 {
            let cut = self.objs.pending.len() - 2048;
            self.objs.pending.drain(..cut);
        }
        let (n_frag, n_set_looted) = (self.native(N_DAMAGE_OBJECT_FRAGMENT_BY_INDEX), self.native(N_SET_ENTITY_FULLY_LOOTED));
        let n_glass = self.native(N_BREAK_ENTITY_GLASS);
        let n_bones = self.native(N_BREAK_ALL_OBJECT_FRAGMENT_BONES);
        // SAFETY: live objects of the title's pool, script commands as its own scripts call them.
        unsafe {
            let me = engine::position(local);
            let mut now: BTreeMap<(usize, u32), u8> = BTreeMap::new();
            let mut out: Vec<(u32, [f32; 3], u8)> = Vec::new();
            for o in engine::Pool::Objects.live() {
                if now.len() >= 5000 {
                    break;
                }
                let at = engine::position(o);
                if at.distance(me) > NEAR_M {
                    continue;
                }
                let Some(generation) = engine::Pool::Objects.slot_of(o) else { continue };
                let at = *self.objs.origin.entry((o, generation)).or_insert(at);
                let state = obj_state(o);
                let real = state;
                let model = engine::model_of(o) as u32;
                // Another player's report for this object: the same state here. The report stays until the
                // title itself says so (c93-92-dry: a case that had only just loaded took "looted" but not
                // the fragment damage: its fragments were not there yet, frag=0), asked again every 2 s.
                if let Some(i) = self.objs.pending.iter().position(|(m, p, _, _)| *m == model && Vec3::new(p[0], p[1], p[2]).distance(at) <= SAME_PLACE_M) {
                    let bits = self.objs.pending[i].2;
                    let todo = bits & !state;
                    let key = (o, generation);
                    if todo == 0 {
                        self.objs.pending.swap_remove(i);
                        if self.objs.tried.remove(&key).is_some() {
                            OBJ_APPLIED.fetch_add(1, Relaxed);
                        } else {
                            OBJ_ALREADY.fetch_add(1, Relaxed);
                        }
                    } else {
                        let t = self.objs.tried.entry(key).or_insert((Instant::now() - Duration::from_secs(10), 0));
                        if t.0.elapsed() >= Duration::from_secs(2) {
                            // A handle only for the few objects a report is applied to (see `obj_state`).
                            let ho = Handle(engine::script_handle(o));
                            *t = (Instant::now(), t.1 + 1);
                            OBJ_TRIES.fetch_add(1, Relaxed);
                            if todo & BROKEN != 0 {
                                // Every fragment the object has (the command refuses an index past the last one,
                                // fn 0x4C20410). Up to 16 left a counter case's pane at fragment health 98 where
                                // the player's own smash leaves 88 (c93-105/106), and "SMASH" still on offer.
                                if let Some(n) = n_frag {
                                    for i in 0..96 {
                                        cmd::invoke(n, Args::new().handle(ho).i32(i), 0);
                                    }
                                }
                                // Glass (a display case's pane, 0bf59581) does not take fragment damage: the
                                // tester's c93-102-play, neither way; c93-104-dry: fragment damage left it
                                // whole, BREAK_ENTITY_GLASS turned "broken" on with fragment health 99, as his
                                // own smash had. Both are given; each kind takes its own.
                                if let Some(n) = n_glass {
                                    cmd::invoke(n, Args::new().handle(ho).vec3(at).f32(3.0).vec3(Vec3::new(0.0, 0.0, -1.0)).f32(1000.0).i32(0).bool(true), 0);
                                }
                                // 0.0.87 test (`REVIVED_OBJ_BONES=1`): the counter case's glass top, which neither of the
                                // two above breaks (tester 2026-12-09: "glass breaking on the table top glass did not
                                // synch").
                                if let Some(n) = n_bones.filter(|_| obj_bones_on()) {
                                    cmd::invoke(n, Args::new().handle(ho), 0);
                                }
                            }
                            if todo & LOOTED != 0 {
                                if let Some(n) = n_set_looted {
                                    cmd::invoke(n, Args::new().handle(ho).bool(true), 0);
                                }
                            }
                            // Given up after a minute of tries: the object does not take it.
                            if t.1 >= 30 {
                                self.objs.pending.swap_remove(i);
                                self.objs.tried.remove(&key);
                                OBJ_GAVE_UP.fetch_add(1, Relaxed);
                            }
                        }
                        // What a report asked for is theirs, not ours to report back when it shows.
                        *self.objs.theirs.entry(key).or_insert(0) |= bits;
                    }
                }
                // Turned broken or looted here since the last look: tell the others. An object first seen
                // already broken is not news (it loaded that way).
                if let Some(old) = self.objs.seen.get(&(o, generation)) {
                    let new = real & !old & !self.objs.theirs.get(&(o, generation)).copied().unwrap_or(0);
                    if new != 0 {
                        out.push((model, [at.x, at.y, at.z], new));
                    }
                }
                now.insert((o, generation), state);
            }
            OBJ_SCANNED.store(now.len() as u64, Relaxed);
            OBJ_PASS_US_MAX.fetch_max(self.objs.last.map_or(0, |t| t.elapsed().as_micros() as u64), Relaxed);
            self.objs.tried.retain(|k, _| now.contains_key(k));
            self.objs.theirs.retain(|k, _| now.contains_key(k));
            self.objs.origin.retain(|k, _| now.contains_key(k));
            self.objs.seen = now;
            if !out.is_empty() {
                if let Ok(mut q) = crate::game::OBJECTS_OUT.lock() {
                    for r in out {
                        if q.len() < 512 {
                            q.push(r);
                            OBJ_SENT.fetch_add(1, Relaxed);
                        }
                    }
                }
            }
        }
    }
}
