//! Upgrade GT(a): what one player's fire does to the car another player is in.
//!
//! Each game only ever hurt its own copy of that car: shot to pieces or blown up here, it stayed whole for the one who
//! sat in it. Now whoever did it says what it did (`Story::CarHit`), and the game whose car it is does the same to the
//! real one; from there it goes to everyone as the state of that car, as before. A car that blows up for its own player
//! blows up for the others too.

use super::*;
use revived_proto::{CarHit, Story};

/// How often a copy is looked at while somebody drives it.
const LOOK_EVERY: Duration = Duration::from_millis(150);
/// Damage this long after our last shot is ours; the rest is what the copy bumps into here and nowhere else.
const OURS_FOR: Duration = Duration::from_millis(1500);
/// A grenade or a car we set on fire goes off later: with an explosion at the car, this long.
const BLAST_OURS_FOR: Duration = Duration::from_secs(12);
const BLAST_M: f32 = 6.0;
/// A car we damaged can burn this long before it goes off.
const BURNS_FOR: Duration = Duration::from_secs(25);
/// An explosion that we made here because another player's car blew up is not ours, nor is what it does to the cars
/// around it: told as such, it blew up the next car its player got into (23.12.2026).
const ECHO_FOR: Duration = Duration::from_secs(3);
const ECHO_M: f32 = 25.0;
/// What is told of a car is about the one that is this near to where it was, and this many seconds' way of it.
const THERE_M: f32 = 12.0;
const THERE_S: f32 = 1.0;
/// Blown up here, and still not a wreck after this long: made one.
const WRECK_IN: Duration = Duration::from_millis(700);
/// The explosion that leaves a car a wreck (`ADD_EXPLOSION`'s kind).
const BLOW_UP: u32 = 0;

#[derive(Default)]
pub(super) struct CarHits {
    last: Option<Instant>,
    /// Per player: the copy they are in or have just left, how it was, whether it is a wreck.
    seen: BTreeMap<u8, Seen>,
    /// Our own car, and whether it was a wreck already.
    mine: Option<(usize, bool)>,
    /// Explosions made here for others.
    echoes: Vec<(Vec3, Instant)>,
    /// Copies blown up here: slot, when, and how often it was tried.
    burning: Vec<(usize, u32, Instant, u8)>,
    pub(super) sent: u64,
    pub(super) taken: u64,
}

/// `car` stands where one was said to be, that does `speed` now.
fn there(off: f32, speed: f32) -> bool {
    off <= THERE_M + speed * THERE_S
}

/// What the game's own record of who hurt a car, our last shot and an explosion beside it say about a change of it.
/// A bump between the cars is nobody's fire: until 0.12.0 anything within 1.5 s of the fire button was ours.
fn is_ours(record: Option<bool>, shot: Option<Duration>, blast: bool, echo: bool) -> bool {
    let recorded = record.unwrap_or_else(|| shot.is_some_and(|t| t < OURS_FOR));
    !echo && shot.is_some_and(|t| (recorded && t < BURNS_FOR) || (blast && t < BLAST_OURS_FOR))
}

struct Seen {
    car: usize,
    parts: damage::Parts,
    wreck: bool,
    blast: Option<Instant>,
    /// When our fire last did something to it.
    hurt: Option<Instant>,
}

/// Nothing left of it: the game's own measure of an entity's health.
fn wreck(car: usize) -> bool {
    // SAFETY: a live vehicle (the callers' check).
    let (h, max) = unsafe { engine::health_and_max(car) };
    max > 0.0 && h <= 0.0
}

fn blow_up(car: usize) {
    // SAFETY: a live vehicle; the native's own arguments (place, kind, 0, damage, heard, unseen, shake).
    unsafe {
        let at = engine::position(car);
        cmd::call(&g::ADD_EXPLOSION, Args::new().vec3(at).u32(BLOW_UP).u32(0).f32(1.0).bool(true).bool(false).f32(1.0), 0);
    }
}

const N_IS_CONTROL_PRESSED: u64 = 0x6A8D_A5B5_0C5D_E432;

impl World {
    /// The button that fires, on foot or in a car, is down.
    pub(super) fn fire_button(&mut self) -> bool {
        static ACTIONS: OnceLock<[u32; 5]> = OnceLock::new();
        let actions = ACTIONS.get_or_init(|| {
            ["INPUT_ATTACK", "INPUT_ATTACK2", "INPUT_VEH_ATTACK", "INPUT_VEH_ATTACK2", "INPUT_VEH_PASSENGER_ATTACK"].map(viper_rt::hash::joaat)
        });
        let Some(n) = self.native(N_IS_CONTROL_PRESSED) else { return false };
        // SAFETY: (i32 pad, u32 action) -> bool; an action the game doesn't know is not pressed.
        actions.iter().any(|a| unsafe { cmd::invoke(n, Args::new().i32(0).u32(*a), 1) }.bool())
    }

    /// The copy of the car player `id` is in, or got out of last.
    pub(super) fn car_of_player(&self, id: u8) -> Option<usize> {
        match self.cars.get(&id) {
            Some(c) => (c.live() && c.settled_for(0)).then_some(c.ptr),
            None => self.parked_of.get(&id).and_then(|p| self.parked.iter().find(|c| c.ptr == *p && c.live())).map(|c| c.ptr),
        }
    }

    /// The car we drive, or got out of last while it is still here. Not another player's that we ride in.
    pub(super) fn my_own_car(&self, local: usize) -> Option<usize> {
        // SAFETY: `local` is a live ped.
        let car = unsafe { engine::ped_vehicle(local) }
            .or_else(|| self.veh_last_mine.filter(|(c, s)| engine::Pool::Vehicles.slot_of(*c) == Some(*s)).map(|(c, _)| c))?;
        (!self.cars.values().any(|c| c.ptr == car)).then_some(car)
    }

    /// Whether the game holds the local player for the last one who hurt `ent` since this was asked last (`None`: it can't be
    /// asked). Only by their own hand: what their car bumps into isn't it.
    pub(super) fn hurt_by_us(&mut self, ent: usize) -> Option<bool> {
        let (by, clear) = (self.native(N_HAS_ENTITY_BEEN_DAMAGED_BY_ENTITY)?, self.native(N_CLEAR_ENTITY_LAST_DAMAGE_ENTITY)?);
        // SAFETY: a live entity (the callers' check) and the live local ped.
        unsafe {
            let (h, me) = (Handle(engine::script_handle(ent)), Handle(engine::script_handle(engine::local_ped())));
            let yes = cmd::invoke(by, Args::new().handle(h).handle(me).bool(false).bool(false), 1).bool();
            if yes {
                cmd::invoke(clear, Args::new().handle(h), 0);
            }
            Some(yes)
        }
    }

    /// Something was blown up here for another player a moment ago, near `at`.
    fn echo_at(&self, at: Vec3) -> bool {
        self.car_hits.echoes.iter().any(|(p, t)| t.elapsed() < ECHO_FOR && p.distance(at) < ECHO_M)
    }

    /// Another player's car blew up: it does here, and nobody takes that for our doing.
    fn blow_up_theirs(&mut self, car: usize) {
        // SAFETY: a live vehicle.
        self.car_hits.echoes.push((unsafe { engine::position(car) }, Instant::now()));
        if let Some(slot) = engine::Pool::Vehicles.slot_of(car) {
            self.car_hits.burning.retain(|b| b.0 != car);
            self.car_hits.burning.push((car, slot, Instant::now(), 0));
        }
        blow_up(car);
    }

    /// Whether this copy is a wreck, or is about to be one.
    pub(super) fn copy_is_wreck(&self, car: usize) -> bool {
        wreck(car) || self.car_hits.burning.iter().any(|b| b.0 == car && engine::Pool::Vehicles.slot_of(car) == Some(b.1))
    }

    /// Copies that were blown up and stand there whole: again, and then their health is taken.
    fn burning_tick(&mut self) {
        self.car_hits.echoes.retain(|(_, t)| t.elapsed() < ECHO_FOR);
        let mut again = Vec::new();
        self.car_hits.burning.retain_mut(|(car, slot, at, tries)| {
            if engine::Pool::Vehicles.slot_of(*car) != Some(*slot) || wreck(*car) || *tries >= 3 {
                return false;
            }
            if at.elapsed() >= WRECK_IN {
                (*at, *tries) = (Instant::now(), *tries + 1);
                again.push((*car, *tries));
            }
            true
        });
        for (car, tries) in again {
            // SAFETY: a live vehicle.
            unsafe {
                self.car_hits.echoes.push((engine::position(car), Instant::now()));
                if tries >= 2 {
                    set_health(car, 0.0);
                }
            }
            blow_up(car);
        }
    }

    /// Every game tick, before the state of the cars goes in and out.
    pub(super) fn car_hits_tick(&mut self, local: usize) {
        let ids: BTreeSet<u8> = self.cars.keys().chain(self.parked_of.keys()).copied().collect();
        self.car_hits.seen.retain(|id, _| ids.contains(id));
        self.burning_tick();
        if self.last_local_shot.is_some_and(|t| t.elapsed() < BLAST_OURS_FOR) {
            // An explosion is there for a few frames only.
            for s in self.car_hits.seen.values_mut().filter(|s| !s.wreck) {
                if engine::Pool::Vehicles.slot_of(s.car).is_none() {
                    continue;
                }
                // SAFETY: a live vehicle; any kind of explosion within that many metres.
                let on = unsafe { cmd::call(&g::IS_EXPLOSION_IN_SPHERE, Args::new().i32(-1).vec3(engine::position(s.car)).f32(BLAST_M), 1).bool() };
                if on {
                    s.blast = Some(Instant::now());
                }
            }
        }
        if self.car_hits.last.is_some_and(|t| t.elapsed() < LOOK_EVERY) {
            return;
        }
        self.car_hits.last = Some(Instant::now());
        let Some(n) = VehNatives::get(self) else { return };
        for id in ids {
            self.car_hits_look(&n, id);
        }
        // Ours blew up: it does on the other screens too.
        let mine = self.my_own_car(local).map(|c| (c, wreck(c)));
        if let (Some((car, true)), Some((was, false))) = (mine, self.car_hits.mine) {
            let me = LOCAL_ID.load(Relaxed) as u8;
            if car == was && me != 0 {
                self.say_car_hit(car, CarHit { car: me, boom: true, ..Default::default() });
            }
        }
        self.car_hits.mine = mine;
    }

    /// Looks at the copy of player `id`'s car and tells what we did to it since the last look.
    pub(super) fn car_hits_look(&mut self, n: &VehNatives, id: u8) {
        let Some(car) = self.car_of_player(id) else { return };
        // SAFETY: a live, settled vehicle.
        let now = unsafe { n.read(car) };
        let gone = wreck(car);
        let shot = self.last_local_shot.map(|t| t.elapsed());
        let record = self.hurt_by_us(car);
        // SAFETY: a live vehicle.
        let echo = self.echo_at(unsafe { engine::position(car) });
        let doomed = self.car_hits.burning.iter().any(|b| b.0 == car);
        let Some(s) = self.car_hits.seen.get_mut(&id).filter(|s| s.car == car) else {
            self.car_hits.seen.insert(id, Seen { car, parts: now, wreck: gone, blast: None, hurt: None });
            return;
        };
        let blast = s.blast.is_some_and(|t| t.elapsed() < Duration::from_secs(1));
        let ours = is_ours(record, shot, blast, echo);
        let boom = gone && !s.wreck && !echo && (ours || s.hurt.is_some_and(|t| t.elapsed() < BURNS_FOR));
        // (Said to have blown up, it is a wreck from then on, not from when the game has made it one.)
        let was = std::mem::replace(&mut s.wreck, gone || doomed) || doomed;
        if was || (!ours && !boom) {
            s.parts = now;
            return;
        }
        let Some(hit) = damage::done(s.parts, now).or(boom.then(CarHit::default)) else { return };
        s.parts = now;
        s.hurt = Some(Instant::now());
        self.say_car_hit(car, CarHit { car: id, boom, ..hit });
    }

    /// The state of that copy was set from outside: what changed by it is nobody's fire.
    pub(super) fn car_hits_reset(&mut self, n: &VehNatives, car: usize) {
        for s in self.car_hits.seen.values_mut().filter(|s| s.car == car) {
            // SAFETY: a live vehicle.
            s.parts = unsafe { n.read(car) };
        }
    }

    /// Which players' cars are this copy (for a look at it before its state is set).
    pub(super) fn car_hits_players(&self, car: usize) -> Vec<u8> {
        self.car_hits.seen.iter().filter(|(_, s)| s.car == car).map(|(id, _)| *id).collect()
    }

    fn say_car_hit(&mut self, car: usize, hit: CarHit) {
        // SAFETY: a live vehicle (the callers' check).
        let (model, at) = unsafe { (engine::model_of(car) as u32, engine::position(car)) };
        let hit = CarHit { model, at: [at.x, at.y, at.z], ..hit };
        crate::core::worldlog::event("car-hit", &format!("told {hit:?}"));
        self.car_hits.sent += 1;
        crate::game::story_out(Story::CarHit(hit));
    }

    /// Another player says what happened to a car: ours, which they shot at, or their own, which blew up.
    pub(super) fn car_hit_heard(&mut self, local: usize, from: u8, hit: CarHit) {
        let me = LOCAL_ID.load(Relaxed) as u8;
        let car = if hit.car == me { self.my_own_car(local) } else if hit.car == from { self.car_of_player(from) } else { None };
        // SAFETY: a live vehicle.
        let Some(car) = car.filter(|c| unsafe { engine::model_of(*c) } as u32 == hit.model) else { return };
        // SAFETY: a live vehicle.
        let (off, speed) = unsafe { (engine::position(car).distance(Vec3::new(hit.at[0], hit.at[1], hit.at[2])), engine::velocity(car).map_or(0.0, |v| v.x.hypot(v.y))) };
        let same = there(off, speed);
        crate::core::worldlog::event("car-hit", &format!("#{from} says {hit:?}{}", if same { "" } else { " (of another car)" }));
        if !same {
            return;
        }
        self.car_hits.taken += 1;
        if wreck(car) {
            return;
        }
        if hit.car == me {
            if let Some(n) = VehNatives::get(self) {
                // SAFETY: as above.
                unsafe {
                    let have = n.read(car);
                    n.apply(car, have, damage::with(have, &hit));
                }
            }
        }
        if hit.boom {
            self.blow_up_theirs(car);
            for s in self.car_hits.seen.values_mut().filter(|s| s.car == car) {
                s.wreck = true; // not ours to tell
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const JUST: Option<Duration> = Some(Duration::from_millis(300));

    #[test]
    fn a_bump_is_not_our_fire() {
        assert!(!is_ours(Some(false), JUST, false, false), "the fire button was down, but the car was only bumped into");
        assert!(is_ours(Some(true), JUST, false, false));
        assert!(!is_ours(Some(true), None, false, false), "we have not fired at all");
        assert!(is_ours(None, JUST, false, false), "the game can't be asked: as before");
        assert!(is_ours(Some(false), Some(Duration::from_secs(5)), true, false), "our grenade");
        assert!(!is_ours(Some(true), JUST, true, true), "what blew up here did so for another player");
    }

    #[test]
    fn what_is_said_of_a_car_is_about_that_one() {
        assert!(there(3.0, 0.0) && there(35.0, 30.0));
        assert!(!there(60.0, 0.0), "their next car of the same kind, somewhere else");
    }
}
