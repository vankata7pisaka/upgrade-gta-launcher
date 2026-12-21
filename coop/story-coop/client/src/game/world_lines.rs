//! The game side of the world log (`core::worldlog`): the players five times a second, the traffic and
//! pedestrians once a second. On the world's host the lines say what is true; on the other PC they say what its
//! game shows for it.

use super::*;
use crate::core::worldlog;
use revived_proto::{AmbientEntity, AmbientKind};
use std::fmt::Write as _;

const PLAYERS_EVERY: Duration = Duration::from_millis(200);
const WORLD_EVERY: Duration = Duration::from_secs(1);
/// This game's own vehicles and peds that belong to neither player nor host, nearest first.
const MAX_OWN: usize = 40;
const OWN_WITHIN_M: f32 = 90.0;

#[derive(Default)]
pub(super) struct WorldLines {
    players_at: Option<Instant>,
    world_at: Option<Instant>,
    /// (world host and whether that is us, our role and flags, in control): an event when it changes.
    state: Option<(u32, (u8, u8), bool)>,
    /// As the host: what the other players are told of, as it was at the last scan.
    pub(super) there: Vec<AmbientEntity>,
}

/// A number JSON can hold.
fn num(v: f32) -> f32 {
    if v.is_finite() { v } else { 0.0 }
}

fn pos(p: Vec3) -> String {
    format!("[{:.2},{:.2},{:.2}]", num(p.x), num(p.y), num(p.z))
}

fn speed(v: [f32; 3]) -> f32 {
    num(v.iter().map(|c| c * c).sum::<f32>().sqrt())
}

/// # Safety
/// `ent` must be a live vehicle or ped.
unsafe fn speed_of(ent: usize) -> f32 {
    engine::velocity(ent).map_or(0.0, |v| speed([v.x, v.y, v.z]))
}

/// A vehicle as it stands in this game.
///
/// # Safety
/// `car` must be a live vehicle.
unsafe fn vehicle(car: usize) -> String {
    format!("\"m\":\"{:08x}\",\"p\":{},\"h\":{:.2},\"s\":{:.1}", engine::model_of(car) as u32, pos(engine::position(car)), num(engine::heading(car)), speed_of(car))
}

impl World {
    pub(super) fn world_log_tick(&mut self, local: usize, peers: &[Peer]) {
        if !worldlog::on() {
            return;
        }
        let Some(t) = worldlog::server_ms() else { return };
        let state = (AMBIENT_HOST.load(Relaxed), coop::my_role_and_flags(), INTERACTIVE.load(Relaxed));
        if self.lines.state != Some(state) {
            self.lines.state = Some(state);
            let (host, (role, flags), control) = state;
            let role = revived_proto::coop_role::name(role);
            worldlog::event("state", &format!("world host #{} ({}), role {role} flags {flags:#04x}, in control {control}", host & 0xff, if host & 0x100 != 0 { "us" } else { "not us" }));
        }
        let due = |at: Option<Instant>, every: Duration| at.is_none_or(|a| a.elapsed() >= every);
        if due(self.lines.players_at, PLAYERS_EVERY) {
            self.lines.players_at = Some(Instant::now());
            // SAFETY: `local` is a live ped (checked by the tick); the others are checked below.
            worldlog::write(unsafe { self.players_line(t, local, peers) });
        }
        if due(self.lines.world_at, WORLD_EVERY) {
            self.lines.world_at = Some(Instant::now());
            // SAFETY: as above.
            let clock = self.clock_now();
            worldlog::write(unsafe { self.world_line(t, local, clock) });
        }
    }

    /// This game's time of day, minutes since midnight.
    fn clock_now(&mut self) -> Option<i32> {
        let (h, m) = (self.native(cmd_file::N_GET_CLOCK_HOURS)?, self.native(cmd_file::N_GET_CLOCK_MINUTES)?);
        // SAFETY: the title's own clock getters, no arguments (as `clock_sync` calls them).
        Some(unsafe { cmd::invoke(h, &Args::new(), 1).i32() * 60 + cmd::invoke(m, &Args::new(), 1).i32() })
    }

    /// Whose car `car` is, in this game.
    fn car_of(&self, car: usize, mine: Option<usize>) -> String {
        if Some(car) == mine {
            return "me".into();
        }
        if let Some((id, _)) = self.cars.iter().find(|(_, c)| c.ptr == car) {
            return format!("#{id}");
        }
        if self.amb_cars.values().chain(self.amb_parked.values()).any(|(c, _, _)| c.ptr == car) { "copy".into() } else { "own".into() }
    }

    unsafe fn players_line(&self, t: u64, local: usize, peers: &[Peer]) -> String {
        let host = AMBIENT_HOST.load(Relaxed);
        let mine = engine::ped_vehicle(local);
        let live = engine::Pool::Peds.live();
        let mut s = format!(
            "{{\"k\":\"p\",\"t\":{t},\"host\":{},\"own\":{},\"rtt\":{},\"me\":{{\"id\":{},\"p\":{},\"h\":{:.2},\"s\":{:.1},\"car\":",
            host & 0xff,
            host & 0x100 != 0,
            Some(RTT_MS.load(Relaxed)).filter(|r| *r != u32::MAX).unwrap_or(0),
            LOCAL_ID.load(Relaxed),
            pos(engine::position(local)),
            num(engine::heading(local)),
            speed_of(local)
        );
        match mine {
            Some(car) => {
                let seat = crate::game::vehicle::seat_of(crate::game::mem::base(), car, local).unwrap_or(0xff);
                let _ = write!(s, "{{{},\"seat\":{seat},\"of\":\"{}\"}}", vehicle(car), self.car_of(car, None));
            }
            None => s.push_str("null"),
        }
        s.push_str("},\"peers\":[");
        for (i, p) in peers.iter().enumerate() {
            let slot = p.id as usize % worldlog::DELAY_MS.len();
            let _ = write!(
                s,
                "{}{{\"id\":{},\"p\":{},\"h\":{:.2},\"s\":{:.1},\"lost\":{},\"delay\":{},\"missed\":{},\"car\":",
                if i > 0 { "," } else { "" },
                p.id,
                pos(p.at),
                num(p.heading),
                speed(p.velocity),
                p.lost,
                worldlog::DELAY_MS[slot].load(Relaxed),
                worldlog::MISSED[slot].load(Relaxed)
            );
            match &p.vehicle {
                Some(v) => {
                    let at = Vec3::new(v.pos[0] as f32, v.pos[1] as f32, v.pos[2] as f32);
                    let _ = write!(s, "{{\"m\":\"{:08x}\",\"p\":{},\"h\":{:.2},\"s\":{:.1},\"seat\":{}}}", v.model, pos(at), num(quat_heading(v.rot)), speed(v.vel), v.seat);
                }
                None => s.push_str("null"),
            }
            s.push_str(",\"body\":");
            match self.actors.get(&p.id).filter(|a| a.live()) {
                Some(a) => {
                    let inside = engine::ped_vehicle(a.ptr).map_or("none".into(), |c| self.car_of(c, mine));
                    let _ = write!(s, "{{\"p\":{},\"in\":\"{inside}\"}}", pos(engine::position(a.ptr)));
                }
                None => s.push_str("null"),
            }
            s.push_str(",\"copy\":");
            match self.cars.get(&p.id).filter(|c| c.live()) {
                Some(c) => {
                    let inside = live.iter().filter(|x| engine::ped_vehicle(**x) == Some(c.ptr)).count();
                    let _ = write!(s, "{{{},\"made\":{},\"in\":{inside}}}", vehicle(c.ptr), !c.adopted);
                }
                None => s.push_str("null"),
            }
            s.push('}');
        }
        s.push_str("]}");
        s
    }

    unsafe fn world_line(&self, t: u64, local: usize, clock: Option<i32>) -> String {
        let host = AMBIENT_HOST.load(Relaxed);
        let own = host & 0x100 != 0;
        let (prev, next, blend) = crate::game::LOCAL_WEATHER.lock().ok().and_then(|w| *w).unwrap_or_default();
        let mut s = format!(
            "{{\"k\":\"w\",\"t\":{t},\"host\":{},\"own\":{own},\"env\":{{\"clock\":{},\"weather\":\"{prev:08x}>{next:08x}\",\"blend\":{:.2},\"mission\":{},\"wanted\":{}}},\"list\":[",
            host & 0xff,
            clock.unwrap_or(-1),
            num(blend),
            coop::mission_flag_active(),
            LOCAL_WANTED.load(Relaxed)
        );
        let mut first = true;
        // kind, key, model, x, y, z, heading, speed, flags; for a copy also where the host has it and how old
        // that report is (ms).
        let mut item = |kind: &str, key: u16, model: u32, at: Vec3, h: f32, v: f32, flags: u8, want: Option<(Vec3, u128)>| {
            let _ = write!(s, "{}[\"{kind}\",{key},\"{model:08x}\",{:.2},{:.2},{:.2},{:.2},{:.1},{flags}", if first { "" } else { "," }, num(at.x), num(at.y), num(at.z), num(h), num(v));
            if let Some((w, age)) = want {
                let _ = write!(s, ",{:.2},{:.2},{:.2},{age}", num(w.x), num(w.y), num(w.z));
            }
            s.push(']');
            first = false;
        };
        let at_of = |e: &AmbientEntity| Vec3::new(e.pos[0] as f32, e.pos[1] as f32, e.pos[2] as f32);
        if own {
            for e in &self.lines.there {
                let (kind, h) = if e.kind == AmbientKind::Vehicle { ("v", quat_heading([0.0, 0.0, e.rot[2], e.rot[3]])) } else { ("p", ped_yaw(e)) };
                item(kind, e.key, e.model, at_of(e), h, speed(e.vel), e.flags, None);
            }
        } else {
            for (key, (c, e, seen)) in self.amb_cars.iter().chain(&self.amb_parked).filter(|(_, (c, _, _))| c.live()) {
                item("v", *key, c.model, engine::position(c.ptr), engine::heading(c.ptr), speed_of(c.ptr), e.flags, Some((at_of(e), seen.elapsed().as_millis())));
            }
            for (key, (a, e, seen, _)) in self.amb_peds.iter().filter(|(_, (a, _, _, _))| a.live()) {
                item("p", *key, e.model, engine::position(a.ptr), engine::heading(a.ptr), speed_of(a.ptr), e.flags, Some((at_of(e), seen.elapsed().as_millis())));
            }
        }
        s.push_str("],\"rest\":[");
        if !own {
            // What only this game has: the other player can't see any of it.
            let me = engine::position(local);
            let mine = engine::ped_vehicle(local);
            let known: BTreeSet<usize> = self
                .cars
                .values()
                .chain(&self.parked)
                .chain(self.amb_cars.values().map(|(c, _, _)| c))
                .chain(self.amb_parked.values().map(|(c, _, _)| c))
                .map(|c| c.ptr)
                .chain(mine)
                .chain(self.actors.values().map(|a| a.ptr))
                .chain(self.amb_peds.values().map(|(a, _, _, _)| a.ptr))
                .chain(std::iter::once(local))
                .collect();
            let cars = engine::Pool::Vehicles.live().into_iter().filter(|p| !self.own_cars_hidden.contains_key(p)).map(|p| ("v", p));
            let peds = engine::Pool::Peds.live().into_iter().filter(|p| crate::game::puppet::human_ped(*p) && !self.own_hidden.contains(p)).map(|p| ("p", p));
            let mut rest: Vec<(f32, &str, usize)> =
                cars.chain(peds).filter(|(_, p)| !known.contains(p)).map(|(k, p)| (engine::position(p).distance(me), k, p)).filter(|(d, _, _)| *d <= OWN_WITHIN_M).collect();
            rest.sort_by(|a, b| a.0.total_cmp(&b.0));
            for (i, (_, kind, p)) in rest.into_iter().take(MAX_OWN).enumerate() {
                let at = engine::position(p);
                let _ = write!(s, "{}[\"{kind}\",\"{:08x}\",{:.2},{:.2},{:.2},{:.1}]", if i > 0 { "," } else { "" }, engine::model_of(p) as u32, num(at.x), num(at.y), num(at.z), speed_of(p));
            }
        }
        let _ = write!(
            s,
            "],\"n\":{{\"made\":{},\"gone\":{},\"warps\":{},\"car_warps\":{},\"placed\":{},\"blocked\":{},\"left\":{},\"held\":{},\"cleared\":{},\"hidden\":{},\"loans\":{}}}}}",
            self.amb_made + self.park_made,
            self.amb_gone + self.park_gone,
            self.amb_warps,
            self.car_warps,
            CARS_PLACED.load(Relaxed),
            CAR_BLOCKED_TICKS.load(Relaxed),
            PASSENGERS_LEFT.load(Relaxed),
            HELD_STOPS.load(Relaxed),
            self.traffic_cleared + self.walkers_cleared,
            self.own_cars_hidden.len() + self.own_hidden.len(),
            LOANS_TAKEN.load(Relaxed)
        );
        s
    }
}
