//! What a car copy does while the car it follows stands still.
//!
//! Forcing a velocity on a standing copy every tick makes it shove whatever is next to it, and a copy that can't
//! reach its spot (a pump, a kerb or another car is in the way here) drives into it and bounces back forever.

use std::time::{Duration, Instant};

/// Slower than this (m/s) the followed car counts as standing.
pub const STANDING_MPS: f32 = 0.3;
/// On its spot: metres and radians.
const ON_SPOT_M: f32 = 0.5;
const ON_SPOT_RAD: f32 = 0.12;
/// Near enough to leave alone until it is put on the spot.
const NEAR_M: f32 = 1.5;
const NEAR_RAD: f32 = 0.3;
/// No closer for this long: it won't get there by itself.
const NO_PROGRESS: Duration = Duration::from_millis(1500);
/// Times a copy is put on its spot before it is left where it is (something here keeps pushing it off).
const PLACES: u8 = 2;
/// Then it is tried again only this often: what was in the way, or the ground that had not loaded, may have changed.
const AGAIN: Duration = Duration::from_secs(10);
/// On its spot for this long, what pushed it off before no longer counts.
const SETTLED: Duration = Duration::from_secs(3);

/// A held copy moving faster than this (m/s) is moving by itself: the body in its driver's seat has the game's
/// own AI, which drives off as soon as nothing steers the car.
const SELF_MOVING_MPS: f32 = 0.3;
/// Stopped this many times, something is driving it: the engine goes off too.
const DRIVEN_STOPS: u16 = 30;

/// A copy being kept where it is.
#[derive(Clone, Copy, Debug, Default)]
pub struct Hold {
    stops: u16,
}

impl Hold {
    /// `v`: the copy's velocity. Returns the velocity to give it, if it has to be stopped (a copy that is still is
    /// left alone: a velocity forced on it every tick shoves whoever touches it), and whether to switch its engine
    /// off now.
    pub fn tick(&mut self, v: [f32; 3]) -> (Option<[f32; 3]>, bool) {
        if v[0].hypot(v[1]) <= SELF_MOVING_MPS {
            return (None, false);
        }
        self.stops = self.stops.saturating_add(1);
        (Some([0.0, 0.0, v[2].min(0.0)]), self.stops == DRIVEN_STOPS)
    }

    /// The engine was switched off, and has to go on again when the copy is let go.
    pub fn engine_off(&self) -> bool {
        self.stops >= DRIVEN_STOPS
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// Leave it to the game.
    Rest,
    /// Move slowly towards the spot.
    Creep,
    /// Put it on the spot, once.
    Place,
}

#[derive(Clone, Copy, Debug)]
pub struct Standing {
    best_m: f32,
    since: Instant,
    placed: u8,
    on_spot: Option<Instant>,
}

impl Standing {
    pub fn new(err_m: f32, now: Instant) -> Self {
        Self { best_m: err_m, since: now, placed: 0, on_spot: None }
    }

    /// `err_m` and `turn` (radians): how far the copy is from the standing car. `may_place`: nobody is in the
    /// copy or where it would go.
    pub fn step(&mut self, err_m: f32, turn: f32, may_place: bool, now: Instant) -> Step {
        let turn = turn.abs();
        if err_m < ON_SPOT_M && turn < ON_SPOT_RAD {
            self.best_m = err_m;
            self.since = now;
            if now.duration_since(*self.on_spot.get_or_insert(now)) >= SETTLED {
                self.placed = 0;
            }
            return Step::Rest;
        }
        self.on_spot = None;
        if err_m < self.best_m - 0.1 {
            self.best_m = err_m;
            self.since = now;
        }
        if now.duration_since(self.since) >= NO_PROGRESS {
            if may_place && (self.placed < PLACES || now.duration_since(self.since) >= AGAIN) {
                self.placed = self.placed.saturating_add(1);
                self.best_m = err_m;
                self.since = now;
                return Step::Place;
            }
            return Step::Rest;
        }
        if err_m < NEAR_M && turn < NEAR_RAD { Step::Rest } else { Step::Creep }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(err: f32, turn: f32, may_place: bool) -> Vec<Step> {
        let t0 = Instant::now();
        let mut s = Standing::new(err, t0);
        (0..600).map(|i| s.step(err, turn, may_place, t0 + Duration::from_millis(i * 17))).collect()
    }

    #[test]
    fn a_still_copy_is_not_touched() {
        let mut h = Hold::default();
        for _ in 0..600 {
            assert_eq!(h.tick([0.1, 0.1, -0.5]), (None, false));
        }
        assert!(!h.engine_off());
    }

    /// The first 0.1.1 session: copies of standing cars reached 6 m/s on their own.
    #[test]
    fn a_copy_that_drives_off_is_stopped_and_then_switched_off_once() {
        let mut h = Hold::default();
        let mut off = 0;
        for _ in 0..600 {
            let (stop, now_off) = h.tick([3.0, 4.0, 1.0]);
            assert_eq!(stop, Some([0.0, 0.0, 0.0]));
            off += u32::from(now_off);
        }
        assert_eq!(off, 1);
        assert!(h.engine_off());
    }

    #[test]
    fn a_copy_on_its_spot_is_never_touched() {
        assert!(run(0.2, 0.05, true).iter().all(|s| *s == Step::Rest));
    }

    #[test]
    fn a_blocked_copy_is_placed_twice_and_then_left_alone() {
        for (err, turn) in [(3.0, 0.0), (1.0, 0.1), (0.1, 1.2)] {
            let steps = run(err, turn, true);
            assert_eq!(steps.iter().filter(|s| **s == Step::Place).count(), 2, "{err} m, {turn} rad");
            assert!(steps[400..].iter().all(|s| *s == Step::Rest), "{err} m, {turn} rad");
        }
    }

    #[test]
    fn a_car_that_fell_through_unloaded_ground_is_put_back_in_the_end() {
        let t0 = Instant::now();
        let mut s = Standing::new(40.0, t0);
        let placed = (0..2400).filter(|i| s.step(40.0, 0.0, true, t0 + Duration::from_millis(i * 17)) == Step::Place).count();
        assert_eq!(placed, 5, "twice at once, then every 10 s (41 s in all)");
    }

    #[test]
    fn with_someone_in_it_a_blocked_copy_rests() {
        let steps = run(3.0, 0.0, false);
        assert!(!steps.contains(&Step::Place));
        assert!(steps[100..].iter().all(|s| *s == Step::Rest));
    }

    #[test]
    fn a_copy_that_gets_closer_keeps_creeping() {
        let t0 = Instant::now();
        let mut s = Standing::new(6.0, t0);
        for i in 0..200u64 {
            let err = 6.0 - i as f32 * 0.02;
            assert_eq!(s.step(err, 0.0, true, t0 + Duration::from_millis(i * 17)), Step::Creep, "at {err} m");
        }
    }
}
