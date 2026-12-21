//! A137 (P3.4, P3.5, P3.7) and A140 (P3.2): the trainer behind the F8 menu, and other players' bodies that the
//! local player can hurt when the server's PvP rule says so.
//!
//! The menu (`menu.rs`) shows pages and hands over [`Action`]s; this file carries them out with the game's own
//! commands: god mode (damage multipliers 0, re-applied every second, as VIper does), never wanted (wanted level
//! cleared, maximum 0, police ignore us), heal, repair, a vehicle spawner by category (the game's own vehicle
//! list with names; the car is made the way remote players' cars are, so the world finishes it before we sit in
//! it), playing as another ped model (the game's player-switch command onto a new ped; our own ped is kept,
//! hidden, for the way back), and into another player's car.
//!
//! PvP (the tester, 2026-12-09: "players are Lucia and Jason, prohibited by the game to be shot"): a remote
//! player's body is a ped of a story character's model. When both players are PvP-active (Event::PvpState from
//! the server; an older server sends none, then always), the body leaves the player's relationship group for a
//! civilian one and is set damageable, so our shots hurt it and A79 reports the hit. Passive: back as it was.
//! `bodypvp 0|1|2` (test command) turns this off / always on / automatic (default).
use super::*;
use crate::game::menu::{Action, View};
use std::sync::atomic::AtomicU8;

/// A143 (new F8 menu): SHVI names; signatures assumed from GTA V's and checked in a runner job before release.
const N_GET_PED_MAX_ARMOUR_IN_SLOT: u64 = 0x9B2B_5774_6024_69A3;
const N_SET_PED_ARMOUR_IN_SLOT: u64 = 0xC335_7AF4_A6E5_DEC9;
const N_SET_PED_MOVE_RATE_OVERRIDE: u64 = 0x5AF5_C62E_F7A4_07F0;
const N_RESET_PED_MOVE_RATE_OVERRIDE: u64 = 0xA61F_8F08_4BE6_748A;
const N_RESET_PED_STAMINA: u64 = 0x38FC_39F2_C9AE_C500;
const N_SET_NEW_WAYPOINT: u64 = 0x43D5_F41A_ED04_7FF0;

/// Changes to these natives are A137's (VI NativeDB hashes).
const N_SET_PED_INTO_VEHICLE: u64 = 0x61E3_F9C2_08A4_F29D;
const N_SET_ENTITY_CAN_BE_DAMAGED: u64 = 0x46F1_79E0_F2F9_2ADD;
const N_GET_ENTITY_CAN_BE_DAMAGED: u64 = 0x0D0F_FA02_8A20_618C;
const N_SET_ENTITY_INVINCIBLE: u64 = 0x3BD9_0347_5A3C_78C9;
const N_SET_ENTITY_CAN_BE_DAMAGED_BY_RELATIONSHIP_GROUP: u64 = 0x79B6_1FEA_F10E_504E;
// 0.0.83 (tester 2026-12-09: "even with PVP on my gun is still lowered when hovering over the other player"):
// what the game thinks of a body, and the levers that may make it a target. Names and hashes from the SHVI list
// (tools/shvi), signatures as GTA V's.
const N_IS_PED_FRIENDLY_WITH: u64 = 0x3FC6_097E_2684_3D85;
const N_GET_RELATIONSHIP_BETWEEN_PEDS: u64 = 0xF150_8EDE_145A_52C5;
const N_SET_RELATIONSHIP_BETWEEN_GROUPS: u64 = 0xC8A5_C852_40DA_1476;
const N_SET_PED_CONFIG_FLAG: u64 = 0x40BE_3B9C_E6EC_01B3;
const N_GET_ENTITY_PLAYER_IS_FREE_AIMING_AT: u64 = 0xF47C_F152_597E_83EE;
const N_IS_PLAYER_FREE_AIMING: u64 = 0xB41E_3162_6C90_6982;
const N_IS_PED_SHOOTING: u64 = 0x32F8_0E5E_CB9E_97D7;
const N_SET_GAMEPLAY_CAM_WORLD_HEADING: u64 = 0x224E_1DBA_852E_7778;
const N_GET_GAMEPLAY_CAM_RELATIVE_HEADING: u64 = 0xFB76_6755_3B54_0AC9;
/// 0.0.84 (tester 2026-12-09: "they would ragdol on the shooters side but not the person being shot. they shouldnt
/// ragdol"): other players' bodies never ragdoll here; only their own game decides how they fall.
pub(super) const N_SET_PED_CAN_RAGDOLL: u64 = 0xA95A_B1D5_4ED7_C88F;
const N_SET_PED_CAN_RAGDOLL_FROM_PLAYER_IMPACT: u64 = 0x16F5_45DA_2066_C11A;
const N_IS_PED_RAGDOLL_T: u64 = 0xA7E3_A4AA_B81B_1688;

/// joaat of the relationship group names (checked: joaat("COP") is the REL_GROUP_COP the game uses).
pub(super) const REL_GROUP_PLAYER: u32 = 0x6F07_83F5;
const REL_GROUP_CIVMALE: u32 = 0x02B8_FA80;
const REL_GROUP_CIVFEMALE: u32 = 0x4703_3600;

const NO_DAMAGE: [f32; g::damage::TYPES] = [0.0; g::damage::TYPES];
const FULL_DAMAGE: [f32; g::damage::TYPES] = [1.0; g::damage::TYPES];
/// The wanted maximum when never-wanted is switched off and the one before is unknown (the game's own in free
/// roam, c93-111).
const WANTED_MAX: u32 = 6;
/// `vehicle.rs`: the vehicle model's type (`eVehicleType`) at model info + this.
const VEH_MODEL_TYPE_OFF: usize = 0x1dc;
/// Models streaming key for the spawner (bodies use player ids, the test car 254).
pub(super) const SPAWN_KEY: u8 = 253;

/// `bodypvp`: 0 leave bodies as the game makes them, 1 always damageable, 2 follow the server's PvP states.
pub(super) static BODY_PVP_MODE: AtomicU8 = AtomicU8::new(2);
pub(super) static BODIES_OPENED: AtomicU64 = AtomicU64::new(0);
pub(super) static BODIES_CLOSED: AtomicU64 = AtomicU64::new(0);

pub(super) const CATEGORIES: [&str; 9] = ["Cars", "Emergency", "Motorcycles", "Bicycles", "Quads", "Boats", "Helicopters", "Planes", "Other"];

fn category(veh_type: u32, label: &str) -> usize {
    match veh_type {
        0 => {
            let l = label.to_ascii_lowercase();
            const EMERGENCY: [&str; 12] = ["police", "sheriff", "ambulance", "fire", "ranger", "trooper", "swat", "marshal", "prison", "coast guard", "fib", "patrol"];
            if EMERGENCY.iter().any(|k| l.contains(k)) {
                1
            } else {
                0
            }
        }
        7 => 2,
        8 => 3,
        2 => 4,
        9..=11 => 5,
        5 => 6,
        1 | 6 => 7,
        _ => 8,
    }
}

struct God {
    ped: usize,
    saved: [f32; g::damage::TYPES],
}

#[derive(Default)]
pub(super) struct Trainer {
    god: Option<God>,
    pub(super) god_on: bool,
    pub(super) never_wanted: bool,
    /// The game's wanted maximum before never wanted (c93-111: 6 in free roam), put back when it goes off.
    wanted_max_before: Option<u32>,
    every_second: Option<Instant>,
    pub(super) vehicles: Vec<(&'static str, Vec<(u64, String)>)>,
    pub(super) models: Vec<(Option<u64>, String)>,
    models_at: Option<Instant>,
    all_peds: Option<Vec<u64>>,
    /// The car the spawner made last (pointer), and since when we wait to sit in it.
    pub(super) spawned: Option<usize>,
    seat_wait: Option<(usize, Instant, String)>,
    /// A spawn waiting for its model to stream in: (hash, since).
    pub(super) spawn_wait: Option<(u64, Instant)>,
    /// Playing as another model: our own ped (kept hidden) and the one we play as now, as (ptr, slot).
    original: Option<(usize, u32)>,
    current: Option<(usize, u32)>,
    /// A model change waiting for its model: (hash, model id, request word, since).
    model_wait: Option<(u64, u32, u16, Instant)>,
    /// Bodies made damageable: id -> (body ptr, its group before).
    opened: BTreeMap<u8, (usize, u32)>,
    /// A civilian relationship group the game has (found once).
    civ_group: Option<u32>,
    pub(super) pvp_me: String,
    pub(super) pvp_others: Vec<String>,
    pub(super) passive: bool,
    pub(super) teams: bool,
    pub(super) team: u8,
    pub(super) chat: Vec<String>,
    /// When the civilian group was last looked for (at most once a second while none is known).
    civ_tried: Option<Instant>,
    /// Bodies whose ragdoll is off: id -> body ptr.
    no_ragdoll: BTreeMap<u8, usize>,
    /// `bodyaim watch S`: until when, and frames (all, free-aiming, aimed at a body, shooting).
    aim_watch: Option<(Instant, String, [u32; 4])>,
    /// A143: run speed (1.0: the game's own) and stamina kept full.
    run_speed: f32,
    stamina: bool,
    /// The answer to the last action, for the menu and the log.
    pub(super) result: String,
    pub(super) log: Vec<String>,
}

fn live(p: Option<(usize, u32)>) -> Option<(usize, u32)> {
    p.filter(|&(ptr, slot)| engine::Pool::Peds.slot_of(ptr) == Some(slot))
}

impl Trainer {
    /// The peds the trainer keeps that aren't the player (our own ped, hidden while we play as another model).
    pub(super) fn own_peds(&self) -> Option<usize> {
        live(self.original).map(|(p, _)| p).filter(|p| *p != engine::local_ped())
    }

    pub(super) fn view(&self) -> View<'_> {
        View {
            god: self.god_on,
            never_wanted: self.never_wanted,
            vehicles: &self.vehicles,
            models: &self.models,
            pvp_me: self.pvp_me.clone(),
            pvp_others: self.pvp_others.clone(),
            passive: self.passive,
            teams: self.teams,
            team: self.team,
            chat: self.chat.clone(),
            result: &self.result,
        }
    }

    pub(super) fn done(&mut self, text: String) {
        self.log.push(format!("trainer: {text}"));
        self.result = text;
    }

    /// The game's vehicle list by category, names in the player's language (once; the list only changes while
    /// content loads).
    pub(super) fn read_vehicles(&mut self) {
        let mut cats: Vec<(&'static str, Vec<(u64, String)>)> = CATEGORIES.iter().map(|c| (*c, Vec::new())).collect();
        for mi in engine::Pool::VehicleModels.live() {
            // SAFETY: live pool model infos; the type byte says it is a vehicle model before the vehicle fields.
            let (hash, kind, name, make) = unsafe {
                if engine::rd::<u8>(mi + g::archetype::MODEL_TYPE) & g::archetype::MODEL_TYPE_MASK != g::archetype::TYPE_VEHICLE {
                    continue;
                }
                (
                    engine::rd::<u64>(mi + g::archetype::MODEL_HASH),
                    engine::rd::<u32>(mi + VEH_MODEL_TYPE_OFF),
                    engine::rd::<u32>(mi + g::vehicle_model::NAME_LABEL),
                    engine::rd::<u32>(mi + g::vehicle_model::MAKE_LABEL),
                )
            };
            if matches!(kind, 12 | 13) {
                continue; // trains: they need their tracks
            }
            let name = engine::text(name).unwrap_or_default();
            let make = engine::text(make).unwrap_or_default();
            let label = match (make.is_empty(), name.is_empty()) {
                (false, false) => format!("{make} {name}"),
                (true, false) => name,
                (false, true) => format!("{make} {:08x}", hash as u32),
                (true, true) => format!("Vehicle {:08x}", hash as u32),
            };
            cats[category(kind, &label)].1.push((hash, label));
        }
        for (_, list) in &mut cats {
            list.sort_by(|a, b| a.1.to_ascii_lowercase().cmp(&b.1.to_ascii_lowercase()));
            list.dedup_by_key(|e| e.0);
        }
        let counts: Vec<String> = cats.iter().map(|(c, l)| format!("{c}={}", l.len())).collect();
        self.log.push(format!("trainer: vehicle list read: {}", counts.join(" ")));
        self.vehicles = cats;
    }

    /// Models to play as: our own character, the other players' characters, the people around us, then every
    /// ped model the game has (by hash: the game keeps no names for them).
    fn read_models(&mut self, local: usize, bodies: &[(String, usize)]) {
        let mut out: Vec<(Option<u64>, String)> = vec![(None, "My own character".into())];
        let mut seen: Vec<u64> = Vec::new();
        let own = live(self.original).map_or(local, |(p, _)| p);
        // SAFETY: live pool peds.
        unsafe {
            seen.push(engine::model_of(own));
            for (name, b) in bodies {
                let h = engine::model_of(*b);
                if !seen.contains(&h) {
                    seen.push(h);
                    out.push((Some(h), format!("{name}'s character ({:08x})", h as u32)));
                }
            }
            let here = engine::position(local);
            let mut near: Vec<(f32, u64)> = engine::Pool::Peds
                .live()
                .into_iter()
                .filter(|p| *p != local && super::super::puppet::human_ped(*p))
                .map(|p| (engine::position(p).distance(here), engine::model_of(p)))
                .collect();
            near.sort_by(|a, b| a.0.total_cmp(&b.0));
            for (d, h) in near {
                if !seen.contains(&h) && out.len() < 40 {
                    seen.push(h);
                    out.push((Some(h), format!("Person {d:.0} m away ({:08x})", h as u32)));
                }
            }
        }
        let all = self.all_peds.get_or_insert_with(|| {
            let mut v: Vec<u64> = engine::all_models().into_iter().filter(|(_, k)| *k == g::archetype::TYPE_PED).map(|(h, _)| h).collect();
            v.sort_by_key(|h| *h as u32);
            v
        });
        for h in all.iter() {
            if !seen.contains(h) {
                out.push((Some(*h), format!("Ped model {:08x}", *h as u32)));
            }
        }
        self.models = out;
    }
}

impl World {
    /// Every tick after the menu: carries out the menu's actions, keeps god mode and never wanted on, finishes
    /// spawns and model changes, and opens or closes other players' bodies to our shots.
    pub(super) fn trainer_tick(&mut self, local: usize, peers: &[Peer]) {
        if engine::Pool::Peds.slot_of(local).is_none() {
            return;
        }
        if self.menu.open && self.trainer.vehicles.is_empty() {
            self.trainer.read_vehicles();
        }
        if self.menu.open && self.trainer.models_at.is_none_or(|t| t.elapsed() >= Duration::from_secs(5)) {
            self.trainer.models_at = Some(Instant::now());
            let bodies: Vec<(String, usize)> = peers
                .iter()
                .filter_map(|p| self.actors.get(&p.id).filter(|a| a.live()).map(|a| (p.name.clone(), a.ptr)))
                .collect();
            self.trainer.read_models(local, &bodies);
        }
        self.menu.travel_step(local);
        for action in std::mem::take(&mut self.menu.actions) {
            self.trainer.result.clear();
            self.trainer_do(local, action);
        }
        self.trainer_keep(local);
        self.spawn_step(local);
        self.model_step(local);
        self.pvp_view(peers);
        self.body_pvp();
        self.aim_watch_tick(local);
        if self.menu.log.is_none() && !self.trainer.log.is_empty() {
            self.menu.log = Some(self.trainer.log.remove(0));
        }
    }

    pub(super) fn trainer_do(&mut self, local: usize, action: Action) {
        match action {
            Action::God(on) => {
                self.trainer.god_on = on;
                if !on {
                    if let Some(g) = self.trainer.god.take() {
                        if engine::Pool::Peds.slot_of(g.ped).is_some() {
                            unsafe { engine::set_damage_multipliers(g.ped, &g.saved) };
                        }
                    }
                }
                self.trainer.every_second = None;
                self.trainer.done(format!("god mode {}", if on { "on" } else { "off" }));
            }
            Action::NeverWanted(on) => {
                self.trainer.never_wanted = on;
                unsafe {
                    if on {
                        if self.trainer.wanted_max_before.is_none() {
                            self.trainer.wanted_max_before = Some(engine::max_wanted_level()).filter(|m| *m > 0);
                        }
                        engine::clear_wanted_level(local);
                        engine::set_max_wanted_level(0);
                    } else {
                        engine::set_max_wanted_level(self.trainer.wanted_max_before.take().unwrap_or(WANTED_MAX));
                    }
                    engine::set_ignored_by_police(local, on);
                }
                self.trainer.done(format!("never wanted {}", if on { "on" } else { "off" }));
            }
            Action::Heal => {
                let ok = unsafe { engine::heal(local) };
                self.trainer.done(if ok { "healed".into() } else { "can't heal while dying".into() });
            }
            Action::Repair => match unsafe { engine::ped_vehicle(local) } {
                Some(v) => {
                    unsafe { engine::repair_vehicle(v) };
                    self.trainer.done("vehicle repaired".into());
                }
                None => self.trainer.done("not in a vehicle".into()),
            },
            Action::Spawn(hash) => {
                self.trainer.spawn_wait = Some((hash, Instant::now()));
                self.models.pending.remove(&SPAWN_KEY);
            }
            Action::Model(hash) => self.model_start(local, hash),
            Action::CarStore(slot) => self.car_store(local, slot as usize),
            Action::CarTake(slot) => self.car_take(slot as usize),
            Action::IntoCar(id) => self.into_car(local, id),
            Action::Armor => {
                // A143: SHVI names, signatures assumed (ped, slot) -> int and (ped, slot, amount); slot 0.
                let (Some(n_max), Some(n_set)) = (self.native(N_GET_PED_MAX_ARMOUR_IN_SLOT), self.native(N_SET_PED_ARMOUR_IN_SLOT)) else {
                    self.trainer.done("armor: the game has no armor command here".into());
                    return;
                };
                // SAFETY: live local ped; script commands as named in the SHVI list.
                let max = unsafe {
                    let h = Handle(engine::script_handle(local));
                    let max = cmd::invoke(n_max, Args::new().handle(h).i32(0), 1).i32();
                    let max = if (1..=1000).contains(&max) { max } else { 100 };
                    cmd::invoke(n_set, Args::new().handle(h).i32(0).i32(max), 0);
                    max
                };
                self.trainer.done(format!("armor filled ({max})"));
            }
            Action::RunSpeed(v) => {
                self.trainer.run_speed = v.clamp(1.0, 2.0);
                if self.trainer.run_speed <= 1.0 {
                    if let Some(n) = self.native(N_RESET_PED_MOVE_RATE_OVERRIDE) {
                        // SAFETY: live local ped.
                        unsafe { cmd::invoke(n, Args::new().handle(Handle(engine::script_handle(local))), 0) };
                    }
                }
                self.trainer.done(format!("run speed {:.1}x", self.trainer.run_speed));
            }
            Action::Stamina(on) => {
                self.trainer.stamina = on;
                self.trainer.done(format!("infinite stamina {}", if on { "on" } else { "off" }));
            }
            Action::WaypointAt(x, y) => match self.native(N_SET_NEW_WAYPOINT) {
                Some(n) => {
                    // SAFETY: two floats, as GTA V's _SET_NEW_WAYPOINT.
                    unsafe { cmd::invoke(n, Args::new().f32(x).f32(y), 0) };
                    self.trainer.done("waypoint set".into());
                }
                None => self.trainer.done("the game has no waypoint command here".into()),
            },
            Action::Chat(text) => {
                if let Ok(mut q) = crate::game::CHAT_OUT.lock() {
                    if q.len() < 16 {
                        q.push(text.clone());
                    }
                }
                self.trainer.log.push(format!("trainer: sent {text:?}"));
            }
        }
    }

    /// God mode and never wanted, re-applied every second (a death, a model change or a mission resets them).
    fn trainer_keep(&mut self, local: usize) {
        // A143: run speed every frame (the game resets an override each frame), stamina every second below.
        if self.trainer.run_speed > 1.0 {
            if let Some(n) = self.native(N_SET_PED_MOVE_RATE_OVERRIDE) {
                let v = self.trainer.run_speed;
                // SAFETY: live local ped; (ped, float) as GTA V's.
                unsafe { cmd::invoke(n, Args::new().handle(Handle(engine::script_handle(local))).f32(v), 0) };
            }
        }
        let stamina = self.trainer.stamina && self.trainer.every_second.is_none_or(|s| s.elapsed() >= Duration::from_secs(1));
        if stamina {
            if let Some(n) = self.native(N_RESET_PED_STAMINA) {
                // SAFETY: live local ped; (ped) as named in the SHVI list.
                unsafe { cmd::invoke(n, Args::new().handle(Handle(engine::script_handle(local))), 0) };
            }
        }
        let t = &mut self.trainer;
        if t.every_second.is_some_and(|s| s.elapsed() < Duration::from_secs(1)) {
            return;
        }
        t.every_second = Some(Instant::now());
        // SAFETY: `local` is a live pool ped (checked by the caller).
        unsafe {
            if t.god_on {
                match &t.god {
                    Some(g) if g.ped == local => {
                        if engine::damage_multipliers(local) != Some(NO_DAMAGE) {
                            engine::set_damage_multipliers(local, &NO_DAMAGE);
                            t.log.push("trainer: god mode re-applied (the game had changed it)".into());
                        }
                    }
                    _ => {
                        let saved = engine::damage_multipliers(local).filter(|m| *m != NO_DAMAGE).unwrap_or(FULL_DAMAGE);
                        engine::set_damage_multipliers(local, &NO_DAMAGE);
                        t.god = Some(God { ped: local, saved });
                    }
                }
            }
            if t.never_wanted {
                if engine::wanted_level(local) > 0 {
                    engine::clear_wanted_level(local);
                }
                if engine::max_wanted_level() != 0 {
                    engine::set_max_wanted_level(0);
                }
                if engine::ignored_by_police(local) == Some(false) {
                    engine::set_ignored_by_police(local, true);
                }
            }
        }
    }

    /// The spawner: the model streams in, the car is made 4 m ahead (7 m from a car), the last spawned car is
    /// removed unless we sit in it, and we are put in the driver's seat once the world has finished the car.
    fn spawn_step(&mut self, local: usize) {
        if let Some((hash, since)) = self.trainer.spawn_wait {
            let Some(info) = engine::lookup_model(hash).filter(|m| m.kind == g::archetype::TYPE_VEHICLE) else {
                self.trainer.spawn_wait = None;
                self.trainer.done(format!("{:08x} is not a vehicle model", hash as u32));
                return;
            };
            if !engine::model_loaded(info.id) {
                if since.elapsed() >= Duration::from_secs(10) {
                    self.trainer.spawn_wait = None;
                    self.models.done(SPAWN_KEY);
                    self.trainer.done("the vehicle didn't load in 10 s".into());
                } else {
                    self.models.pending.entry(SPAWN_KEY).or_insert_with(|| (engine::request_model(info.id), Instant::now()));
                }
                return;
            }
            self.trainer.spawn_wait = None;
            if !veh_room() {
                self.models.done(SPAWN_KEY);
                self.trainer.done("the game is busy making vehicles; try again in a moment".into());
                return;
            }
            // SAFETY: live local ped.
            let (here, h, mine) = unsafe { (engine::position(local), engine::heading(local), engine::ped_vehicle(local)) };
            let ahead = if mine.is_some() { 7.0 } else { 4.0 };
            let at = Vec3::new(here.x - h.sin() * ahead, here.y + h.cos() * ahead, here.z + 0.5);
            if let Some(old) = self.trainer.spawned.take().filter(|p| Some(*p) != mine) {
                if let Some(i) = self.test_cars.iter().position(|c| c.ptr == old) {
                    self.test_cars.remove(i).remove();
                }
            }
            match engine::create_vehicle(info.id, at, h) {
                Some((ptr, params)) => {
                    let awake = unsafe { engine::add_entity_to_world_and_wake(ptr) };
                    self.test_cars.push(Car { slot: engine::Pool::Vehicles.slot_of(ptr), settled: None, finished: false, ptr, model: hash as u32, params, born: Instant::now(), awake, seated: false, adopted: false, started: false, held: None });
                    let label = self.trainer.vehicles.iter().flat_map(|(_, l)| l.iter()).find(|(k, _)| *k == hash).map_or_else(|| format!("{:08x}", hash as u32), |(_, l)| l.clone());
                    self.trainer.spawned = Some(ptr);
                    self.trainer.seat_wait = Some((ptr, Instant::now(), label));
                }
                None => self.trainer.done("the game refused the vehicle".into()),
            }
            self.models.done(SPAWN_KEY);
        }
        if let Some((ptr, since, label)) = self.trainer.seat_wait.clone() {
            let Some(car) = self.test_cars.iter_mut().find(|c| c.ptr == ptr && c.live()) else {
                self.trainer.seat_wait = None;
                self.trainer.done(format!("{label}: gone before we could get in"));
                return;
            };
            if car.settle() && car.born.elapsed() >= Duration::from_millis(600) {
                self.trainer.seat_wait = None;
                let ok = unsafe { engine::seat_ped(local, ptr, 0) };
                self.trainer.done(if ok { format!("spawned {label}") } else { format!("spawned {label} (get in yourself)") });
            } else if since.elapsed() >= Duration::from_secs(5) {
                self.trainer.seat_wait = None;
                self.trainer.done(format!("spawned {label} (get in yourself)"));
            }
        }
    }

    pub(super) fn model_start(&mut self, local: usize, hash: Option<u64>) {
        let Some(hash) = hash else {
            self.model_restore(local);
            return;
        };
        let Some(info) = engine::lookup_model(hash).filter(|m| m.kind == g::archetype::TYPE_PED) else {
            self.trainer.done(format!("{:08x} is not a ped model", hash as u32));
            return;
        };
        if let Some((_, _, word, _)) = self.trainer.model_wait.take() {
            if word != 0 {
                engine::release_model_request(word);
            }
        }
        let word = if engine::model_loaded(info.id) { 0 } else { engine::request_model(info.id) };
        self.trainer.model_wait = Some((hash, info.id, word, Instant::now()));
    }

    /// CHANGE_PLAYER_PED onto `new`: camera, controls and wanted level move to it.
    pub(super) fn switch_to(&mut self, new: usize) -> bool {
        let mut a = Args::new();
        a.u32(0).handle(Handle(unsafe { engine::script_handle(new) })).bool(false).bool(false).bool(false);
        // SAFETY: (u8 player, Handle ped, bool, bool, bool) -> bool, as VIper calls it.
        let ok = unsafe { cmd::call(&g::CHANGE_PLAYER_PED, &a, 1) }.bool();
        ok && engine::local_ped() == new
    }

    fn model_step(&mut self, local: usize) {
        let Some((hash, id, word, since)) = self.trainer.model_wait else { return };
        if !engine::model_loaded(id) {
            if since.elapsed() >= Duration::from_secs(10) {
                self.trainer.model_wait = None;
                if word != 0 {
                    engine::release_model_request(word);
                }
                self.trainer.done("the model didn't load in 10 s".into());
            }
            return;
        }
        self.trainer.model_wait = None;
        // SAFETY: live local ped; the new ped is checked against the pool before use.
        unsafe {
            if engine::ped_vehicle(local).is_some() {
                self.trainer.done("get out of the vehicle first".into());
            } else {
                let (pos, h) = (engine::position(local), engine::heading(local));
                let side = Vec3::new(pos.x + h.cos() * 1.5, pos.y + h.sin() * 1.5, pos.z);
                let new = engine::create_ped(id, side, h);
                match engine::Pool::Peds.slot_of(new) {
                    Some(slot) if new != local => {
                        if self.switch_to(new) {
                            engine::set_ped_position(new, pos, true);
                            engine::set_ped_heading(new, h);
                            let old = (local, engine::Pool::Peds.slot_of(local).unwrap_or(0));
                            if live(self.trainer.current) == Some(old) {
                                engine::delete_ped(local);
                            } else {
                                // Our own ped: kept for the way back, out of sight and unhurt.
                                self.trainer.original = Some(old);
                                engine::set_ped_position(local, Vec3::new(side.x, side.y, side.z - 0.5), true);
                                cmd::call(&g::SET_ENTITY_ALPHA, Args::new().handle(Handle(engine::script_handle(local))).i32(0).bool(false), 0);
                                engine::set_damage_multipliers(local, &NO_DAMAGE);
                            }
                            self.trainer.current = Some((new, slot));
                            self.trainer.god = None;
                            self.trainer.every_second = None;
                            self.trainer.done(format!("now playing as {:08x}", hash as u32));
                        } else {
                            engine::delete_ped(new);
                            self.trainer.done("the game refused the player switch".into());
                        }
                    }
                    _ => self.trainer.done("the game refused the new ped".into()),
                }
            }
        }
        if word != 0 {
            engine::release_model_request(word);
        }
    }

    fn model_restore(&mut self, local: usize) {
        let Some((orig, _)) = live(self.trainer.original) else {
            self.trainer.done("already your own character".into());
            return;
        };
        // SAFETY: live peds (checked above and by the caller).
        unsafe {
            if engine::ped_vehicle(local).is_some() {
                self.trainer.done("get out of the vehicle first".into());
                return;
            }
            let (pos, h) = (engine::position(local), engine::heading(local));
            if !self.switch_to(orig) {
                self.trainer.done("the game refused the player switch".into());
                return;
            }
            engine::set_ped_position(orig, pos, true);
            engine::set_ped_heading(orig, h);
            cmd::call(&g::RESET_ENTITY_ALPHA, Args::new().handle(Handle(engine::script_handle(orig))), 0);
            engine::set_damage_multipliers(orig, &FULL_DAMAGE);
            if let Some((cur, _)) = live(self.trainer.current).filter(|(p, _)| *p != orig) {
                engine::delete_ped(cur);
            }
        }
        self.trainer.original = None;
        self.trainer.current = None;
        self.trainer.god = None;
        self.trainer.every_second = None;
        self.trainer.done("back to your own character".into());
    }

    /// Into player `id`'s car (our copy), in the first free seat: the passenger sync (A125) then puts our body
    /// in their real car on their screen.
    pub(super) fn into_car(&mut self, local: usize, id: u8) {
        let Some(car) = self.cars.get(&id).filter(|c| c.live()).map(|c| c.ptr) else {
            self.trainer.done(format!("player #{id} has no car here"));
            return;
        };
        let Some(n) = self.native(N_SET_PED_INTO_VEHICLE) else {
            self.trainer.done("SET_PED_INTO_VEHICLE not found".into());
            return;
        };
        // SAFETY: a live vehicle; (Handle vehicle, i32 seat) -> bool / (Handle vehicle) -> i32.
        unsafe {
            let hc = Handle(engine::script_handle(car));
            let max = cmd::call(&g::GET_VEHICLE_MAX_PASSENGERS, Args::new().handle(hc), 1).i32().clamp(0, 15);
            let seat = (0..max).find(|s| cmd::call(&g::IS_VEHICLE_SEAT_FREE, Args::new().handle(hc).i32(*s), 1).bool());
            match seat {
                Some(s) => {
                    cmd::invoke(n, Args::new().handle(Handle(engine::script_handle(local))).handle(hc).i32(s), 0);
                    let ok = engine::ped_vehicle(local) == Some(car);
                    self.trainer.done(if ok { format!("in #{id}'s car, seat {s}") } else { format!("the game didn't seat us in #{id}'s car") });
                }
                None => self.trainer.done(format!("no free seat in #{id}'s car ({max} passenger seats)")),
            }
        }
    }

    /// PvP page text from the server's states, and the newest chat lines.
    fn pvp_view(&mut self, peers: &[Peer]) {
        use revived_proto::pvp_flags as f;
        const RULES: [&str; 4] = ["off", "opt-in", "on", "teams"];
        let states = crate::game::PVP_IN.lock().map(|m| m.clone()).unwrap_or_default();
        let me = crate::game::LOCAL_ID.load(Relaxed);
        let word = |fl: u8| {
            if fl & f::COUNTDOWN != 0 {
                "leaving passive"
            } else if fl & f::PASSIVE != 0 {
                "passive"
            } else if fl & f::ACTIVE != 0 {
                "PvP on"
            } else {
                "PvP off"
            }
        };
        let t = &mut self.trainer;
        match states.get(&me) {
            Some(&(fl, team)) => {
                let lock = if fl & f::LOCKED != 0 { ", locked (hurt someone)" } else { "" };
                let team_text = if f::rule(fl) == 3 { format!(", team {team}") } else { String::new() };
                t.pvp_me = format!("Server rule: {}.  You: {}{lock}{team_text}", RULES[f::rule(fl) as usize], word(fl));
                t.passive = fl & f::PASSIVE != 0;
                t.teams = f::rule(fl) == 3;
                t.team = team;
            }
            None => {
                t.pvp_me = "The server sends no PvP state (older server): /passive still works".into();
                t.passive = false;
                t.teams = false;
            }
        }
        t.pvp_others = peers
            .iter()
            .map(|p| match states.get(&p.id) {
                Some(&(fl, team)) if f::rule(fl) == 3 => format!("#{} {}: {}, team {team}", p.id, p.name, word(fl)),
                Some(&(fl, _)) => format!("#{} {}: {}", p.id, p.name, word(fl)),
                None => format!("#{} {}: ?", p.id, p.name),
            })
            .collect();
        t.chat = crate::game::CHAT_LINES
            .lock()
            .map(|q| q.iter().map(|(id, text)| if *id == 0 { text.clone() } else { format!("#{id}: {text}") }).collect())
            .unwrap_or_default();
    }

    /// Whether our shots may hurt player `id` now, as the server's PvP states say (no states: an older server,
    /// which checks nothing: yes).
    pub(super) fn pvp_allows(id: u8) -> bool {
        use revived_proto::pvp_flags as f;
        let Ok(states) = crate::game::PVP_IN.lock() else { return true };
        if states.is_empty() {
            return true;
        }
        let me = crate::game::LOCAL_ID.load(Relaxed);
        let (Some(&(mf, mt)), Some(&(tf, tt))) = (states.get(&me), states.get(&id)) else { return true };
        mf & tf & f::ACTIVE != 0 && !(f::rule(mf) == 3 && mt != 0 && mt == tt)
    }

    /// A civilian relationship group the game has, else the commonest group of the street peds near us, never a
    /// group a body is in. c93-116 and the tester's session (0.0.82): bodies are made in group a448ef1c, and one game
    /// picked that same group as "civilian" (a street ped in it was found first), left the body there and the
    /// player's gun stayed lowered on it; the other game picked bab1ea96 and its player could shoot (12 hits).
    fn civ_group(&mut self) -> Option<u32> {
        if let Some(g) = self.trainer.civ_group {
            return Some(g);
        }
        if self.trainer.civ_tried.is_some_and(|t| t.elapsed() < Duration::from_secs(1)) {
            return None;
        }
        self.trainer.civ_tried = Some(Instant::now());
        let n = self.native(N_GET_PED_RELATIONSHIP_GROUP_HASH)?;
        let group_of = |p: usize| unsafe { cmd::invoke(n, Args::new().handle(Handle(engine::script_handle(p))), 1).u32() };
        let local = engine::local_ped();
        let bodies: Vec<usize> = self.actors.values().map(|a| a.ptr).collect();
        let body_groups: Vec<u32> = self.actors.values().filter(|a| a.live()).map(|a| group_of(a.ptr)).collect();
        let usable = |g: u32| g != 0 && g != REL_GROUP_PLAYER && g != REL_GROUP_COP && !body_groups.contains(&g);
        let found = [REL_GROUP_CIVMALE, REL_GROUP_CIVFEMALE].into_iter().find(|h| engine::relationship_group(*h) != 0 && usable(*h));
        let found = found.or_else(|| {
            let mut count: BTreeMap<u32, u32> = BTreeMap::new();
            for p in engine::Pool::Peds.live() {
                // SAFETY: a live pool ped; its task component checked before the native.
                if p != local && !bodies.contains(&p) && super::super::puppet::human_ped(p) && unsafe { ped_has_tasks(p) } {
                    let g = group_of(p);
                    if usable(g) {
                        *count.entry(g).or_default() += 1;
                    }
                }
            }
            count.into_iter().max_by_key(|(_, c)| *c).map(|(g, _)| g)
        });
        if let Some(g) = found {
            self.trainer.log.push(format!("trainer: bodies' PvP group {g:08x} (bodies' own groups {body_groups:08x?})"));
            self.trainer.civ_group = found;
        }
        found
    }

    /// Opens other players' bodies to our shots when PvP allows it, closes them when it doesn't.
    fn body_pvp(&mut self) {
        let mode = BODY_PVP_MODE.load(Relaxed);
        let bodies: Vec<(u8, usize)> = self.actors.iter().filter(|(_, a)| a.live() && a.dressed && a.killed.is_none()).map(|(id, a)| (*id, a.ptr)).collect();
        // Bodies that are gone or were remade: forget them.
        self.trainer.opened.retain(|id, (ptr, _)| bodies.iter().any(|(i, p)| i == id && p == ptr));
        self.trainer.no_ragdoll.retain(|id, ptr| bodies.iter().any(|(i, p)| i == id && p == ptr));
        if let (Some(n_rag), Some(n_impact)) = (self.native(N_SET_PED_CAN_RAGDOLL), self.native(N_SET_PED_CAN_RAGDOLL_FROM_PLAYER_IMPACT)) {
            for (id, ptr) in &bodies {
                if self.trainer.no_ragdoll.get(id) != Some(ptr) {
                    // SAFETY: a live body ped (filtered above this tick).
                    unsafe {
                        let h = Handle(engine::script_handle(*ptr));
                        cmd::invoke(n_rag, Args::new().handle(h).bool(false), 0);
                        cmd::invoke(n_impact, Args::new().handle(h).bool(false), 0);
                    }
                    self.trainer.no_ragdoll.insert(*id, *ptr);
                }
            }
        }
        for (id, ptr) in bodies {
            let want = mode == 1 || (mode == 2 && Self::pvp_allows(id));
            let open = self.trainer.opened.contains_key(&id);
            if want != open {
                self.body_damageable(id, ptr, want);
            }
        }
    }

    /// One body: out of the player's group into a civilian one, damageable by us, or back as it was.
    pub(super) fn body_damageable(&mut self, id: u8, ptr: usize, on: bool) {
        let (n_get_group, n_can, n_get_can, n_invincible, n_by_group) = (
            self.native(N_GET_PED_RELATIONSHIP_GROUP_HASH),
            self.native(N_SET_ENTITY_CAN_BE_DAMAGED),
            self.native(N_GET_ENTITY_CAN_BE_DAMAGED),
            self.native(N_SET_ENTITY_INVINCIBLE),
            self.native(N_SET_ENTITY_CAN_BE_DAMAGED_BY_RELATIONSHIP_GROUP),
        );
        let civ = if on { self.civ_group() } else { None };
        // c93-117: a body opened before any street group was known stayed in its own group (friendly, gun lowered)
        // and was never looked at again. Without a group it stays closed and is tried again.
        if on && civ.is_none() {
            return;
        }
        // SAFETY: a live body ped (checked by the caller this tick); natives take its handle.
        unsafe {
            let h = Handle(engine::script_handle(ptr));
            let group = n_get_group.map_or(0, |n| cmd::invoke(n, Args::new().handle(h), 1).u32());
            let could = n_get_can.map(|n| cmd::invoke(n, Args::new().handle(h), 1).bool());
            let mult = engine::damage_multipliers(ptr).map(|m| m.iter().copied().fold(f32::INFINITY, f32::min));
            if on {
                if let Some(c) = civ.filter(|c| *c != group) {
                    for command in [&g::SET_PED_RELATIONSHIP_GROUP, &g::SET_PED_DEFAULT_RELATIONSHIP_GROUP] {
                        cmd::call(command, Args::new().handle(h).u32(c), 0);
                    }
                }
                if let Some(n) = n_can {
                    cmd::invoke(n, Args::new().handle(h).bool(true), 0);
                }
                if let Some(n) = n_invincible {
                    cmd::invoke(n, Args::new().handle(h).bool(false), 0);
                }
                if let Some(n) = n_by_group {
                    cmd::invoke(n, Args::new().handle(h).bool(true).u32(REL_GROUP_PLAYER), 0);
                }
                if mult.is_some_and(|m| m < 0.5) {
                    engine::set_damage_multipliers(ptr, &FULL_DAMAGE);
                }
                self.trainer.opened.insert(id, (ptr, group));
                BODIES_OPENED.fetch_add(1, Relaxed);
            } else {
                let before = self.trainer.opened.remove(&id).map_or(0, |(_, g)| g);
                if before != 0 && before != group {
                    for command in [&g::SET_PED_RELATIONSHIP_GROUP, &g::SET_PED_DEFAULT_RELATIONSHIP_GROUP] {
                        cmd::call(command, Args::new().handle(h).u32(before), 0);
                    }
                }
                if let Some(n) = n_can {
                    cmd::invoke(n, Args::new().handle(h).bool(false), 0);
                }
                BODIES_CLOSED.fetch_add(1, Relaxed);
            }
            let now_group = n_get_group.map_or(0, |n| cmd::invoke(n, Args::new().handle(h), 1).u32());
            let now_can = n_get_can.map(|n| cmd::invoke(n, Args::new().handle(h), 1).bool());
            self.trainer.log.push(format!(
                "pvp body #{id}: {} | group {group:08x} -> {now_group:08x} (player={:08x}) can_be_damaged {could:?} -> {now_can:?} min_damage_mult {mult:?} natives can={} get={} inv={} by_group={}",
                if on { "open to our shots" } else { "closed" },
                REL_GROUP_PLAYER,
                n_can.is_some(),
                n_get_can.is_some(),
                n_invincible.is_some(),
                n_by_group.is_some()
            ));
        }
    }

    /// `bodyaim ...` (0.0.83 test command): why the local player's gun stays lowered on a body.
    /// `diag LABEL`: per body: friendly either way, relationship either way, relationship group. `face [ID]`: turn us and the camera to that body (default the nearest).
    /// `watch S LABEL`: count frames we free-aim, aim at a body, shoot, for S seconds. `rel N`: relationship N (0 companion .. 5 hate) both ways between PLAYER and each body's group.
    /// `flag N on|off`: config flag N on every body.
    pub(super) fn body_aim(&mut self, local: usize, args: &[&str]) -> String {
        let bodies: Vec<(u8, usize)> = self.actors.iter().filter(|(_, a)| a.live()).map(|(id, a)| (*id, a.ptr)).collect();
        if bodies.is_empty() {
            return "bodyaim: no body".into();
        }
        let me = Handle(unsafe { engine::script_handle(local) });
        let n = |w: &mut Self, h: u64| w.native(h);
        match args.first().copied() {
            Some("diag") => {
                // c93-116: the first version also read 640 config flags and the ped-group membership; one of those
                // calls closed the game, so only these stay.
                let (Some(n_friend), Some(n_rel)) = (n(self, N_IS_PED_FRIENDLY_WITH), n(self, N_GET_RELATIONSHIP_BETWEEN_PEDS)) else {
                    return "bodyaim diag: a native is missing".into();
                };
                let n_group = n(self, N_GET_PED_RELATIONSHIP_GROUP_HASH);
                // SAFETY: live peds; natives take handles.
                unsafe {
                    let parts: Vec<String> = bodies
                        .iter()
                        .map(|(id, p)| {
                            let h = Handle(engine::script_handle(*p));
                            format!(
                                "#{id}: friendly me->it={} it->me={} rel me->it={} it->me={} rel_group={:08x}",
                                cmd::invoke(n_friend, Args::new().handle(me).handle(h), 1).bool(),
                                cmd::invoke(n_friend, Args::new().handle(h).handle(me), 1).bool(),
                                cmd::invoke(n_rel, Args::new().handle(me).handle(h), 1).i32(),
                                cmd::invoke(n_rel, Args::new().handle(h).handle(me), 1).i32(),
                                n_group.map_or(0, |g| cmd::invoke(g, Args::new().handle(h), 1).u32())
                            )
                        })
                        .collect();
                    format!("bodyaim diag {}: {}", args.get(1).unwrap_or(&"-"), parts.join(" | "))
                }
            }
            Some("face") => {
                let here = unsafe { engine::position(local) };
                let want: Option<u8> = args.get(1).and_then(|v| v.parse().ok());
                let Some((id, p)) = bodies.iter().filter(|(i, _)| want.is_none_or(|w| w == *i)).min_by(|a, b| unsafe { engine::position(a.1).distance(here).total_cmp(&engine::position(b.1).distance(here)) }).copied() else {
                    return "bodyaim face: no such body".into();
                };
                // SAFETY: live peds; a heading in radians (quat_heading's), the camera's in degrees.
                unsafe {
                    let at = engine::position(p);
                    let rad = (-(at.x - here.x)).atan2(at.y - here.y);
                    engine::set_ped_heading(local, rad);
                    if let Some(n_cam) = n(self, N_SET_GAMEPLAY_CAM_WORLD_HEADING) {
                        cmd::invoke(n_cam, Args::new().f32(rad.to_degrees()), 0);
                    }
                    let rel = n(self, N_GET_GAMEPLAY_CAM_RELATIVE_HEADING).map(|c| cmd::invoke(c, &Args::new(), 1).f32());
                    format!("bodyaim face #{id}: {:.1} m, heading {:.0} deg, camera relative heading {rel:?}", at.distance(here), rad.to_degrees())
                }
            }
            Some("watch") => {
                let secs: f32 = args.get(1).and_then(|v| v.parse().ok()).unwrap_or(5.0);
                self.trainer.aim_watch = Some((Instant::now() + Duration::from_secs_f32(secs), args.get(2).unwrap_or(&"-").to_string(), [0; 4]));
                format!("bodyaim watch {secs} s")
            }
            Some("rel") => {
                let level: i32 = args.get(1).and_then(|v| v.parse().ok()).unwrap_or(3);
                let (Some(n_set), Some(n_group)) = (n(self, N_SET_RELATIONSHIP_BETWEEN_GROUPS), n(self, N_GET_PED_RELATIONSHIP_GROUP_HASH)) else {
                    return "bodyaim rel: a native is missing".into();
                };
                // SAFETY: live peds; (level, group, group).
                unsafe {
                    let mut out = Vec::new();
                    for (id, p) in &bodies {
                        let g = cmd::invoke(n_group, Args::new().handle(Handle(engine::script_handle(*p))), 1).u32();
                        cmd::invoke(n_set, Args::new().i32(level).u32(REL_GROUP_PLAYER).u32(g), 0);
                        cmd::invoke(n_set, Args::new().i32(level).u32(g).u32(REL_GROUP_PLAYER), 0);
                        out.push(format!("#{id} {g:08x}"));
                    }
                    format!("bodyaim rel {level}: {}", out.join(", "))
                }
            }
            Some("flag") => {
                let (Some(f), on) = (args.get(1).and_then(|v| v.parse::<i32>().ok()), args.get(2) != Some(&"off")) else {
                    return "usage: bodyaim flag N on|off".into();
                };
                let Some(n_set) = n(self, N_SET_PED_CONFIG_FLAG) else { return "bodyaim flag: native missing".into() };
                for (_, p) in &bodies {
                    // SAFETY: live peds.
                    unsafe { cmd::invoke(n_set, Args::new().handle(Handle(engine::script_handle(*p))).i32(f).bool(on), 0) };
                }
                format!("bodyaim flag {f} {on} on {} bodies", bodies.len())
            }
            _ => "usage: bodyaim diag LABEL | face [ID] | watch S LABEL | rel N | flag N on|off".into(),
        }
    }

    /// `bodyaim watch`: one frame's count; the totals go to the log when the time is up.
    fn aim_watch_tick(&mut self, local: usize) {
        let Some((until, label, mut c)) = self.trainer.aim_watch.take() else { return };
        let bodies: Vec<[u64; 2]> = self.actors.values().filter(|a| a.live()).map(|a| unsafe { engine::script_handle(a.ptr) }).collect();
        // SAFETY: natives on the local player (player index 0) and our ped.
        unsafe {
            c[0] += 1;
            if self.native(N_IS_PLAYER_FREE_AIMING).is_some_and(|n| cmd::invoke(n, Args::new().i32(0), 1).bool()) {
                c[1] += 1;
            }
            if let Some(n) = self.native(N_GET_ENTITY_PLAYER_IS_FREE_AIMING_AT) {
                let mut out = [0u64; 2];
                if cmd::invoke(n, Args::new().i32(0).ptr(out.as_mut_ptr()), 1).bool() && out != [0, 0] && bodies.iter().any(|b| b[0] == out[0]) {
                    c[2] += 1;
                }
            }
            if self.native(N_IS_PED_SHOOTING).is_some_and(|n| cmd::invoke(n, Args::new().handle(Handle(engine::script_handle(local))), 1).bool()) {
                c[3] += 1;
            }
        }
        if Instant::now() < until {
            self.trainer.aim_watch = Some((until, label, c));
        } else {
            let line = format!("bodyaim watch {label}: frames={} free_aiming={} at_body={} shooting={} hits_sent={}", c[0], c[1], c[2], c[3], self.hits_sent);
            self.cmd.log.push(line.clone());
            self.trainer.log.push(line);
        }
    }

    /// `bodydmg LABEL`: each body as the PvP code sees it.
    pub(super) fn body_report(&mut self, label: &str) -> String {
        let n_get_group = self.native(N_GET_PED_RELATIONSHIP_GROUP_HASH);
        let n_get_can = self.native(N_GET_ENTITY_CAN_BE_DAMAGED);
        let mut parts = Vec::new();
        let n_is_ragdoll = self.native(N_IS_PED_RAGDOLL_T);
        for (id, a) in self.actors.iter().filter(|(_, a)| a.live()) {
            // SAFETY: live body peds.
            unsafe {
                let h = Handle(engine::script_handle(a.ptr));
                let group = n_get_group.map_or(0, |n| cmd::invoke(n, Args::new().handle(h), 1).u32());
                let can = n_get_can.map(|n| cmd::invoke(n, Args::new().handle(h), 1).bool());
                let (hp, max) = engine::health_and_max(a.ptr);
                let mult = engine::damage_multipliers(a.ptr).map(|m| m.iter().copied().fold(f32::INFINITY, f32::min));
                let ragdoll = n_is_ragdoll.map(|n| cmd::invoke(n, Args::new().handle(h), 1).bool());
                parts.push(format!(
                    "#{id}: open={} ragdoll={ragdoll:?} no_ragdoll_set={} allows={} group={group:08x} can={can:?} hp={hp:.0}/{max:.0} min_mult={mult:?} model={:08x}",
                    self.trainer.opened.contains_key(id),
                    self.trainer.no_ragdoll.contains_key(id),
                    Self::pvp_allows(*id),
                    engine::model_of(a.ptr) as u32
                ));
            }
        }
        format!(
            "bodydmg: label={label} mode={} opened={} closed={} hits_sent={} hits_ignored={} | {}",
            BODY_PVP_MODE.load(Relaxed),
            BODIES_OPENED.load(Relaxed),
            BODIES_CLOSED.load(Relaxed),
            self.hits_sent,
            self.hits_ignored,
            parts.join(" | ")
        )
    }

    /// `bodyshot MODE`: hurt the nearest body once, counted as our shot for the hit check (A79). MODE `us`: a pistol
    /// bullet from 1 m owned by us (we are also the entity it ignores); `none`: the same bullet with no owner;
    /// `apply`: the game's APPLY_DAMAGE_TO_PED (full damage path: proofs, reactions) with us as the source;
    /// `apply0`: the same with no source. c93-112: an ownerless-ignore bullet owned by us did not hurt a body
    /// whose can-be-damaged was on.
    pub(super) fn body_shot(&mut self, local: usize, mode: &str) -> String {
        // SAFETY: live peds.
        unsafe {
            let me = engine::position(local);
            let Some((d, ptr, id)) = self.actors.iter().filter(|(_, a)| a.live()).map(|(id, a)| (engine::position(a.ptr).distance(me), a.ptr, *id)).min_by(|x, y| x.0.total_cmp(&y.0)) else {
                return "no body".into();
            };
            let at = engine::position(ptr);
            let dist = me.distance(at).max(0.5);
            let from = Vec3::new(at.x + (me.x - at.x) / dist, at.y + (me.y - at.y) / dist, at.z + 0.35);
            let to = Vec3::new(at.x, at.y, at.z + 0.3);
            let us = Handle(engine::script_handle(local));
            let hb = Handle(engine::script_handle(ptr));
            let (hp, _) = engine::health_and_max(ptr);
            self.last_local_shot = Some(Instant::now());
            let did = match mode {
                "apply" | "apply0" => {
                    let src = if mode == "apply" { us } else { Handle::NONE };
                    cmd::call(&g::APPLY_DAMAGE_TO_PED, Args::new().handle(hb).i32(20).i32(-1).handle(src).bool(false).u32(0), 0);
                    "APPLY_DAMAGE_TO_PED 20"
                }
                _ => {
                    let Some(n) = self.native(N_SHOOT_SINGLE_BULLET_IGNORE_ENTITY) else { return "SHOOT_SINGLE_BULLET_IGNORE_ENTITY not found".into() };
                    let owner = if mode == "none" { Handle::NONE } else { us };
                    cmd::invoke(n, Args::new().vec3(from).vec3(to).i32(25).bool(true).u32(0x7f02_43fe).handle(owner).bool(true).f32(-1.0).bool(false).handle(owner).handle(Handle::NONE), 0);
                    "pistol bullet 25 from 1 m"
                }
            };
            let (now, _) = engine::health_and_max(ptr);
            format!("{did} at body #{id} ({d:.1} m) mode={mode} hp {hp:.0} -> {now:.0} (same tick; the hit check runs next tick)")
        }
    }
}
