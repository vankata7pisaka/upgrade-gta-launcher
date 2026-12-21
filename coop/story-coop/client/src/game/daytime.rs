//! The server's time of day between two words from it (one every 30 s).

/// Real seconds per game minute, until the server's own pace is known.
const USUAL: f64 = 2.0;

#[derive(Clone, Copy, Debug)]
pub struct Daytime {
    /// Minutes since midnight at `at_us`, when they came in (the client clock).
    minutes: u16,
    at_us: u64,
    /// Real seconds per game minute.
    pace: f64,
    /// The pace between the last two words when it wasn't the one above.
    odd: Option<f64>,
}

impl Daytime {
    pub fn new(minutes: u16, at_us: u64) -> Self {
        Self { minutes, at_us, pace: USUAL, odd: None }
    }

    /// The server says it is `minutes`. Another pace than before counts once it has been seen twice: a server that was
    /// started again begins its day anew, and that jump, taken for a pace, made 20 minutes pass in every second.
    pub fn heard(&mut self, minutes: u16, at_us: u64) {
        let gone = (i32::from(minutes) - i32::from(self.minutes)).rem_euclid(1440);
        let secs = at_us.saturating_sub(self.at_us) as f64 / 1e6;
        if secs > 5.0 {
            // (Infinite: it stands still, as a mission can have it. Run on all the same, the sky went a quarter of an hour
            // ahead and back, again and again.)
            let pace = if gone == 0 { f64::INFINITY } else { secs / f64::from(gone) };
            let like = |p: f64| pace == p || (pace / p - 1.0).abs() < 0.15; // whole minutes, 15 of them in 30 s
            if like(self.pace) {
                self.odd = None;
            } else if self.odd.is_some_and(like) {
                (self.pace, self.odd) = (pace, None);
            } else {
                self.odd = Some(pace);
            }
        }
        (self.minutes, self.at_us) = (minutes, at_us);
    }

    /// Minutes since midnight at `now_us`.
    pub fn at(&self, now_us: u64) -> f64 {
        (f64::from(self.minutes) + now_us.saturating_sub(self.at_us) as f64 / 1e6 / self.pace).rem_euclid(1440.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: u64 = 1_000_000;

    #[test]
    fn a_server_started_again_is_followed_without_racing_there() {
        let mut d = Daytime::new(900, 0);
        d.heard(915, 30 * S);
        // Started again at noon 20 s later.
        d.heard(720, 50 * S);
        assert_eq!(d.at(50 * S), 720.0);
        assert_eq!(d.at(80 * S), 735.0, "at the usual pace");
        d.heard(735, 80 * S);
        assert_eq!(d.at(82 * S), 736.0);
    }

    #[test]
    fn a_server_with_days_of_its_own_length_is_learnt() {
        let mut d = Daytime::new(0, 0);
        d.heard(60, 30 * S);
        d.heard(120, 60 * S);
        assert!((d.at(90 * S) - 180.0).abs() < 1e-9);
    }

    #[test]
    fn a_clock_that_is_held_still_stands_still() {
        let mut d = Daytime::new(600, 0);
        d.heard(600, 10 * S);
        d.heard(600, 20 * S);
        assert_eq!(d.at(29 * S), 600.0);
        // It goes on.
        d.heard(605, 30 * S);
        d.heard(610, 40 * S);
        assert_eq!(d.at(44 * S), 612.0);
    }

    #[test]
    fn midnight_is_passed() {
        let mut d = Daytime::new(1430, 0);
        d.heard(5, 30 * S);
        assert_eq!(d.at(32 * S), 6.0);
        assert_eq!(Daytime::new(1439, 0).at(4 * S), 1.0);
    }
}
