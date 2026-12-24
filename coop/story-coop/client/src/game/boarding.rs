//! Upgrade GT(a): getting into a car, as the others see it.
//!
//! A player's body here walked with them to the door and was in the seat all at once the moment they had sat down. Now
//! their game says which car they are getting into while they are still on the way (`Story::Board`), and the body gets in
//! by itself, door and all. What the game doesn't finish in time is done as before: the body is put in the seat.

use super::*;
use revived_proto::{Board, Story};

/// A body that hasn't sat down by then is put in the seat.
const MOST: Duration = Duration::from_secs(9);
/// The same once its player sits, in a car that still stands: theirs began a moment earlier than ours, and ours may have
/// further to go.
const AFTER_THEM: Duration = Duration::from_millis(3500);
/// Their car drives off: in the seat with it, wherever the body is.
const DRIVES_MPS: f32 = 2.5;
/// The game takes this long to start on it.
const STARTS: Duration = Duration::from_millis(400);
/// Dropped within this time it was refused, and is asked again; later the body has tried (a locked door) and is done.
const REFUSED: Duration = Duration::from_millis(1500);
const TRIES: u8 = 4;
/// Bodies further off than this from the car don't set out for it.
const REACH_M: f32 = 14.0;
/// The car they mean stands this near to where they say it does.
const SAME_M: f32 = 6.0;
const RUN: f32 = 2.0;

#[derive(Default)]
pub(super) struct Boarding {
    /// The car and seat we last said we are getting into.
    told: Option<(usize, i32)>,
    going: BTreeMap<u8, Going>,
    /// The relationship groups of the bodies that are the player's companions for now, as they were.
    group_was: BTreeMap<u8, u32>,
    pub(super) started: u64,
    pub(super) sat: u64,
    pub(super) put: u64,
}

struct Going {
    car: usize,
    slot: Option<u32>,
    since: Instant,
    /// The script's seat number: -1 the driver's.
    seat: i32,
    /// When the game was last asked for it, and how often. (0: not yet, the body first goes round the car with its player.)
    asked: Instant,
    tries: u8,
    /// Another player's body sits in there.
    strangers: bool,
    /// When its player was first heard to sit in it.
    they_sat: Option<Instant>,
}

/// Whether the body is left to get in by itself: it set out `on_its_way` ago, its player sat down `they_sat` ago (if they
/// have), and their car does `speed`.
fn let_it(on_its_way: Duration, they_sat: Option<Duration>, speed: f32) -> bool {
    on_its_way < MOST && they_sat.is_none_or(|t| t < AFTER_THEM && speed < DRIVES_MPS)
}

/// Whether somebody at `at` is on the side of the script's seat number `seat`; the car stands at `car`, `heading` in
/// radians. (The driver's seat, -1, and the odd ones are on the left.)
fn at_its_side(car: Vec3, heading: f32, at: Vec3, seat: i32) -> bool {
    let to_the_right = (at.x - car.x) * heading.cos() + (at.y - car.y) * heading.sin();
    if seat % 2 == 0 { to_the_right > 0.0 } else { to_the_right < 0.0 }
}

#[derive(Debug, PartialEq, Eq)]
enum Task {
    Goes,
    Again,
    Over,
}

/// What becomes of the body's task, last asked for `asked` ago for the `tries`th time; `on`: the game is at it.
fn task_now(on: bool, asked: Duration, tries: u8) -> Task {
    match (on || asked < STARTS, asked < REFUSED && tries < TRIES) {
        (true, _) => Task::Goes,
        (false, true) => Task::Again,
        (false, false) => Task::Over,
    }
}

impl World {
    /// Every tick: says which car the local player is getting into, when that changes.
    pub(super) fn board_tell(&mut self, local: usize) {
        let me_id = LOCAL_ID.load(Relaxed) as u8;
        let natives = (self.native(N_GET_VEHICLE_PED_IS_ENTERING), self.native(N_GET_SEAT_PED_IS_TRYING_TO_ENTER));
        let (Some(n_entering), Some(n_seat)) = natives else { return };
        // SAFETY: the live local ped; the natives take its handle.
        let (inside, now) = unsafe {
            let me = Handle(engine::script_handle(local));
            let target = cmd::invoke(n_entering, Args::new().handle(me).bool(false), 2).handle();
            let car = (!target.is_none()).then(|| cmd::entity_from_handle(target)).filter(|c| engine::Pool::Vehicles.slot_of(*c).is_some());
            (engine::ped_vehicle(local).is_some(), car.map(|c| (c, cmd::invoke(n_seat, Args::new().handle(me), 1).i32())))
        };
        let now = now.filter(|(_, seat)| (-1..=14).contains(seat) && !inside);
        if now == self.boarding.told || me_id == 0 {
            return;
        }
        let was = std::mem::replace(&mut self.boarding.told, now);
        let Some((car, seat)) = now else {
            // Sat down: the state says so. Given up: the body has to turn back.
            if was.is_some() && !inside {
                crate::game::story_out(Story::Board(Board::default()));
            }
            return;
        };
        let theirs = self.cars.iter().find(|(_, c)| c.ptr == car).map(|(id, _)| *id);
        let theirs = theirs.or_else(|| self.parked_of.iter().find(|(_, c)| **c == car).map(|(id, _)| *id));
        let mine = self.veh_last_mine.is_some_and(|(c, s)| c == car && engine::Pool::Vehicles.slot_of(c) == Some(s));
        // SAFETY: a live vehicle.
        let (model, at) = unsafe { (engine::model_of(car) as u32, engine::position(car)) };
        let what = Board { car: theirs.unwrap_or(if mine { me_id } else { 0 }), model, at: [at.x, at.y, at.z], seat: seat as i8 };
        crate::core::worldlog::event("board", &format!("told {what:?}"));
        crate::game::story_out(Story::Board(what));
    }

    /// Another player is on the way into a car, or has given it up.
    pub(super) fn board_heard(&mut self, local: usize, from: u8, b: Board) {
        let Some(body) = self.actors.get(&from).filter(|a| a.live() && a.dressed && a.killed.is_none()).map(|a| a.ptr) else { return };
        // SAFETY: a live body throughout, and live vehicles.
        unsafe {
            let who = Handle(engine::script_handle(body));
            if b.model == 0 {
                let was_on_its_way = self.boarding.going.contains_key(&from);
                self.board_over(from);
                if was_on_its_way && engine::ped_vehicle(body).is_none() {
                    if let Some(n) = self.native(N_CLEAR_PED_TASKS) {
                        cmd::invoke(n, Args::new().handle(who).bool(true).bool(false), 0);
                    }
                }
                return;
            }
            let at = Vec3::new(b.at[0], b.at[1], b.at[2]);
            let me = LOCAL_ID.load(Relaxed) as u8;
            let named = if b.car == 0 { None } else if b.car == me { self.my_own_car(local) } else { self.car_of_player(b.car) };
            let named = named.filter(|c| engine::model_of(*c) as u32 == b.model);
            let car = named.or_else(|| {
                engine::Pool::Vehicles
                    .live()
                    .into_iter()
                    .filter(|c| engine::model_of(*c) as u32 == b.model)
                    .map(|c| (engine::position(c).distance(at), c))
                    .filter(|(d, _)| *d < SAME_M)
                    .min_by(|x, y| x.0.total_cmp(&y.0))
                    .map(|(_, c)| c)
            });
            let near = car.filter(|c| engine::position(*c).distance(engine::position(body)) < REACH_M);
            let (Some(car), None) = (near, engine::ped_vehicle(body)) else { return };
            // A seat somebody of ours sits in is not theirs to take: their body would throw them out.
            let taken = std::iter::once(local).chain(self.actors.iter().filter(|(id, a)| **id != from && a.live()).map(|(_, a)| a.ptr));
            let slot_wanted = (b.seat + 1) as u8;
            if taken.filter(|p| engine::ped_vehicle(*p) == Some(car)).any(|p| crate::game::vehicle::seat_of(crate::game::mem::base(), car, p).is_some_and(|s| script_slot(s) == slot_wanted)) {
                return;
            }
            self.board_start(local, from, body, car, i32::from(b.seat));
        }
    }

    /// Sends `body`, `id`'s, to `car` to get into `seat`.
    ///
    /// The game lets nobody get in beside a driver who is a stranger to them, nor behind the wheel of the player's own car:
    /// it refused within half a second, and the body stood still until it was put in the seat (24.12.2026). So it and those
    /// who sit there are the player's companions meanwhile. A body busy with something else is still refused for a second or
    /// two after that, one that stops what it does first isn't.
    ///
    /// On the wrong side of a car with somebody in it, the game takes the door that is there: it pulled the player out from
    /// behind the wheel and slid across (24.12.2026, no flag of the task's keeps it from that). So the body first goes round
    /// with its player, who does the same in their own game.
    ///
    /// # Safety
    /// A live body and a live vehicle.
    pub(super) unsafe fn board_start(&mut self, local: usize, id: u8, body: usize, car: usize, seat: i32) {
        let there: Vec<(u8, usize)> = self.actors.iter().filter(|(k, a)| **k != id && a.live() && engine::ped_vehicle(a.ptr) == Some(car)).map(|(k, a)| (*k, a.ptr)).collect();
        let n_group = self.native(N_GET_PED_RELATIONSHIP_GROUP_HASH);
        let strangers = !there.is_empty();
        for (k, ptr) in there.into_iter().chain([(id, body)]) {
            if let (Some(n), false) = (n_group, self.boarding.group_was.contains_key(&k)) {
                let h = Handle(engine::script_handle(ptr));
                self.boarding.group_was.insert(k, cmd::invoke(n, Args::new().handle(h), 1).u32());
                cmd::call(&g::SET_PED_RELATIONSHIP_GROUP, Args::new().handle(h).u32(trainer::REL_GROUP_PLAYER), 0);
            }
        }
        let occupied = strangers || engine::ped_vehicle(local) == Some(car);
        let goes_round = occupied && !at_its_side(engine::position(car), engine::heading(car), engine::position(body), seat);
        if !goes_round {
            self.board_ask(body, car, seat, strangers);
        }
        self.leaving.remove(&id);
        self.boarding.started += 1;
        let now = Instant::now();
        self.boarding.going.insert(id, Going { car, slot: engine::Pool::Vehicles.slot_of(car), since: now, seat, asked: now, tries: u8::from(!goes_round), strangers, they_sat: None });
        crate::core::worldlog::event("board", &format!("#{id} into {:08x}, seat {seat}{}", engine::model_of(car) as u32, if goes_round { ", round the car first" } else { "" }));
    }

    /// # Safety
    /// As [`World::board_start`].
    unsafe fn board_ask(&mut self, body: usize, car: usize, seat: i32, stops_first: bool) {
        let n_stop = self.native(N_CLEAR_PED_TASKS_IMMEDIATELY).filter(|_| stops_first);
        if let Some(n) = self.native(N_TASK_ENTER_VEHICLE) {
            let (who, what) = (Handle(engine::script_handle(body)), Handle(engine::script_handle(car)));
            if let Some(stop) = n_stop {
                cmd::invoke(stop, Args::new().handle(who), 0);
            }
            cmd::invoke(n, Args::new().handle(who).handle(what).i32(-1).i32(seat).f32(RUN).i32(1), 0);
        }
    }

    /// `id`'s body has got in, or has given it up. With nobody else on the way, all are to each other what they were.
    fn board_over(&mut self, id: u8) {
        self.boarding.going.remove(&id);
        if !self.boarding.going.is_empty() {
            return;
        }
        let n_group = self.native(N_GET_PED_RELATIONSHIP_GROUP_HASH);
        for (k, group) in std::mem::take(&mut self.boarding.group_was) {
            if let Some(a) = self.actors.get(&k).filter(|a| a.live()) {
                // SAFETY: a live body. (A new body, or one PvP has put elsewhere since, stays as it is.)
                unsafe {
                    let h = Handle(engine::script_handle(a.ptr));
                    if n_group.is_some_and(|n| cmd::invoke(n, Args::new().handle(h), 1).u32() == trainer::REL_GROUP_PLAYER) {
                        cmd::call(&g::SET_PED_RELATIONSHIP_GROUP, Args::new().handle(h).u32(group), 0);
                    }
                }
            }
        }
    }

    /// Whether `id`'s body is getting into a car by itself now; it is then left alone. `car_speed`: its player sits
    /// already, in a car that fast.
    pub(super) fn boards(&mut self, id: u8, body: usize, car_speed: Option<f32>) -> bool {
        if !self.boarding.going.contains_key(&id) {
            return false;
        }
        let n_seat = self.native(N_GET_SEAT_PED_IS_TRYING_TO_ENTER);
        // SAFETY: a live body (the caller's).
        let who = Handle(unsafe { engine::script_handle(body) });
        // SAFETY: as above. (-3: it isn't getting in anywhere.)
        let at_it = unsafe { n_seat.is_none_or(|n| cmd::invoke(n, Args::new().handle(who), 1).i32() >= -1) };
        // SAFETY: as above; the handle is looked up, not kept.
        let pulls = unsafe { self.native(N_GET_JACK_TARGET).map(|n| cmd::invoke(n, Args::new().handle(who), 2).handle()).filter(|t| !t.is_none()).map(|t| cmd::entity_from_handle(t)) };
        // SAFETY: only compares addresses.
        let pulls_one_of_us = pulls.is_some_and(|p| p != 0 && (p == unsafe { engine::local_ped() } || self.actors.values().any(|a| a.ptr == p)));
        let Some(g) = self.boarding.going.get_mut(&id) else { return false };
        // SAFETY: as above.
        let sits = unsafe { engine::ped_vehicle(body) } == Some(g.car);
        if car_speed.is_some() && g.they_sat.is_none() {
            g.they_sat = Some(Instant::now());
            // The very car they said, not the nearest of its kind.
            if let (Some(slot), true) = (g.slot, g.seat == -1) {
                self.car_hint.insert(id, (g.car, slot, Instant::now()));
            }
        }
        let (on, they) = (g.since.elapsed(), g.they_sat.map(|t| t.elapsed()));
        let (car, seat) = (g.car, g.seat);
        if engine::Pool::Vehicles.slot_of(car) != g.slot {
            self.board_over(id);
            return false;
        }
        if g.tries == 0 {
            // SAFETY: live entities, both.
            if !unsafe { at_its_side(engine::position(car), engine::heading(car), engine::position(body), seat) } {
                if car_speed.is_none() && on < MOST {
                    return false;
                }
                self.boarding.put += u64::from(car_speed.is_some());
                crate::core::worldlog::event("board", &format!("#{id} didn't get round the car in {:.1} s", on.as_secs_f32()));
                self.board_over(id);
                return false;
            }
            (g.since, g.asked, g.tries) = (Instant::now(), Instant::now(), 1);
            let strangers = g.strangers;
            // SAFETY: as above.
            unsafe { self.board_ask(body, car, seat, strangers) };
            return true;
        }
        if pulls_one_of_us {
            crate::core::worldlog::event("board", &format!("#{id} would pull one of us out: stopped after {:.1} s", on.as_secs_f32()));
            if let Some(n) = self.native(N_CLEAR_PED_TASKS_IMMEDIATELY) {
                // SAFETY: a live body.
                unsafe { cmd::invoke(n, Args::new().handle(who), 0) };
            }
            self.board_over(id);
            return false;
        }
        if sits && car_speed.is_some() {
            self.boarding.sat += 1;
            crate::core::worldlog::event("board", &format!("#{id} sat down by itself after {:.1} s, {:.1} s after they did", on.as_secs_f32(), they.unwrap_or_default().as_secs_f32()));
            self.board_over(id);
            return false;
        }
        if let_it(on, they, car_speed.unwrap_or(0.0)) {
            match task_now(sits || at_it, g.asked.elapsed(), g.tries) {
                Task::Goes => return true,
                Task::Again => {
                    g.asked = Instant::now();
                    g.tries += 1;
                    // SAFETY: a live body, and the live vehicle it was sent to.
                    unsafe { self.board_ask(body, car, seat, true) };
                    return true;
                }
                // It goes on after its player, who is at the door as well, and sits down with them.
                Task::Over => {
                    crate::core::worldlog::event("board", &format!("#{id} can't get in by itself, {:.1} s, asked {} times", on.as_secs_f32(), g.tries));
                    self.board_over(id);
                    return false;
                }
            }
        }
        self.boarding.put += 1;
        crate::core::worldlog::event("board", &format!("#{id} is put in the seat after {:.1} s", on.as_secs_f32()));
        self.board_over(id);
        if let (None, Some(n)) = (car_speed, self.native(N_CLEAR_PED_TASKS)) {
            // SAFETY: as above. They never got in: the body goes on after them.
            unsafe { cmd::invoke(n, Args::new().handle(Handle(engine::script_handle(body))).bool(true).bool(false), 0) };
        }
        false
    }
}

/// `vehicle::seat_of` counts the driver as 0 and the seat's slot + 1 for everyone else; here: the slot, driver 0.
fn script_slot(seat: u8) -> u8 {
    seat.saturating_sub(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_body_gets_in_by_itself_while_there_is_time() {
        let s = Duration::from_millis;
        assert!(let_it(s(3000), None, 0.0), "on the way");
        assert!(let_it(s(3000), Some(s(500)), 0.0), "its player just sat down");
        assert!(!let_it(s(3000), Some(s(500)), 10.0), "the car drives off with them");
        assert!(!let_it(s(3000), Some(s(4000)), 0.0) && !let_it(s(9500), None, 0.0), "it got stuck");
    }

    #[test]
    fn a_refused_body_asks_again_and_one_at_a_locked_door_does_not() {
        let s = Duration::from_millis;
        assert_eq!(task_now(false, s(100), 1), Task::Goes, "the game hasn't got to it yet");
        assert_eq!(task_now(true, s(5000), 1), Task::Goes, "at the door");
        assert_eq!(task_now(false, s(450), 1), Task::Again, "refused at once");
        assert_eq!(task_now(false, s(450), TRIES), Task::Over, "refused every time");
        assert_eq!(task_now(false, s(3200), 1), Task::Over, "it tried the door: locked");
    }

    #[test]
    fn each_seat_has_its_side() {
        // As in the game on 24.12.2026: heading -147 degrees, the driver's door to the north-east.
        let (car, h) = (Vec3::new(-3102.72, -6497.92, 3.34), -2.57f32);
        let (drivers, passengers) = (Vec3::new(-3101.7, -6497.2, 3.9), Vec3::new(-3103.9, -6498.6, 3.9));
        assert!(at_its_side(car, h, drivers, -1) && !at_its_side(car, h, passengers, -1));
        assert!(at_its_side(car, h, passengers, 0) && !at_its_side(car, h, drivers, 0));
        assert!(at_its_side(car, h, drivers, 1) && at_its_side(car, h, passengers, 2), "the back seats");
    }

    #[test]
    fn seats_are_told_apart() {
        assert_eq!((script_slot(0), script_slot(2), script_slot(3)), (0, 1, 2), "driver, front passenger, back left");
    }
}
