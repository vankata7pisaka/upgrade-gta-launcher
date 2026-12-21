//! When a player who is not the host runs one of the host's cars.
//!
//! A car that player drives into is theirs to simulate from the first touch until it has come to rest: on their PC
//! it is shoved and rolls away at once, and the host's car does what theirs did. Left with the host, the copy stood
//! like a wall until the host's game had seen the crash, and then jumped.

use std::time::{Duration, Instant};

/// Slower than this, the player's car only leans on it (m/s).
const PUSH_MPS: f32 = 1.0;
const REST_MPS: f32 = 0.5;
/// At rest for this long, and no longer touched for this long: it goes back.
const REST: Duration = Duration::from_millis(700);
const UNTOUCHED: Duration = Duration::from_millis(300);
/// Also goes back while the player's car still leans on it.
const REST_LEANING: Duration = Duration::from_secs(3);
/// The longest after the last touch, rolling or not. A car with a driver goes back sooner, so that driver (the
/// host's) can react.
const LONGEST: Duration = Duration::from_secs(8);
const LONGEST_DRIVEN: Duration = Duration::from_secs(3);
/// Run at once, at most (as many as the server passes on, `MAX_LOANS` there).
pub const MOST: usize = 12;
/// Not taken again this soon after it went back.
pub const AGAIN: Duration = Duration::from_millis(500);

#[derive(Clone, Copy, Debug)]
pub struct Loan {
    touched: Instant,
    resting: Option<Instant>,
    driven: bool,
}

impl Loan {
    /// Whether to take a car now: the player's car touches it, and not just by standing next to it.
    pub fn starts(touching: bool, own_speed: f32, its_speed: f32) -> bool {
        touching && own_speed.max(its_speed) > PUSH_MPS
    }

    /// `driven`: one of the host's people is at the wheel.
    pub fn new(driven: bool, now: Instant) -> Self {
        Self { touched: now, resting: None, driven }
    }

    /// Every tick. False: it goes back to the host.
    pub fn keeps(&mut self, touching: bool, speed: f32, now: Instant) -> bool {
        if touching {
            self.touched = now;
        }
        if speed < REST_MPS {
            self.resting.get_or_insert(now);
        } else {
            self.resting = None;
        }
        let rested = self.resting.map_or(Duration::ZERO, |t| now.duration_since(t));
        let untouched = now.duration_since(self.touched);
        let longest = if self.driven { LONGEST_DRIVEN } else { LONGEST };
        !(rested >= REST_LEANING || (untouched >= UNTOUCHED && (rested >= REST || untouched >= longest)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs a loan at 60 Hz; `car(ms)` is (touching, speed). Returns when it went back (ms), if it did.
    fn run(driven: bool, for_ms: u64, car: impl Fn(u64) -> (bool, f32)) -> Option<u64> {
        let t0 = Instant::now();
        let mut l = Loan::new(driven, t0);
        (0..for_ms).step_by(17).find(|ms| {
            let (touching, speed) = car(*ms);
            !l.keeps(touching, speed, t0 + Duration::from_millis(*ms))
        })
    }

    #[test]
    fn a_shunted_car_goes_back_once_it_has_come_to_rest() {
        // Hit for 200 ms, rolls for 2 s.
        let back = run(false, 10_000, |ms| (ms < 200, if ms < 2_000 { 6.0 } else { 0.0 })).unwrap();
        assert!((2_700..2_800).contains(&back), "{back}");
    }

    #[test]
    fn a_car_being_pushed_stays_with_the_one_who_pushes() {
        assert_eq!(run(false, 60_000, |_| (true, 4.0)), None);
        assert_eq!(run(true, 60_000, |_| (true, 4.0)), None);
    }

    #[test]
    fn one_that_never_stops_goes_back_anyway_sooner_with_a_driver() {
        let empty = run(false, 20_000, |ms| (ms < 100, 5.0)).unwrap();
        let driven = run(true, 20_000, |ms| (ms < 100, 5.0)).unwrap();
        assert!((8_000..8_200).contains(&empty) && (3_000..3_200).contains(&driven), "{empty} {driven}");
    }

    #[test]
    fn leaning_on_a_parked_car_neither_takes_nor_keeps_it() {
        assert!(!Loan::starts(true, 0.2, 0.0));
        assert!(!Loan::starts(false, 30.0, 0.0));
        assert!(Loan::starts(true, 5.0, 0.0) && Loan::starts(true, 0.0, 5.0), "hit, or hit by it");
        assert!((2_990..3_100).contains(&run(false, 10_000, |_| (true, 0.1)).unwrap()));
    }
}
