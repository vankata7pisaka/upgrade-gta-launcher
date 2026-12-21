//! When a player's state was true, on the server's clock.
//!
//! The time a packet arrives carries the network's jitter: at 20 m/s, 15 ms early or late is 30 cm, and the
//! others saw that player's car hop back and forth along the road by as much. The sender's own clock has no
//! such jitter, so it gives the spacing, and the quickest packet so far gives the offset.

/// The offset may rise by 1/128 of the difference per packet, so a route that really got longer is followed
/// within a few seconds.
const RISE_DIV: i64 = 128;
/// Clocks this far from what is expected: the sender's clock was restarted or stood still.
const RESTART_US: i64 = 1_000_000;

#[derive(Clone, Copy, Debug, Default)]
pub struct StampClock {
    /// Server clock minus sender clock, as seen on the quickest packet.
    offset: Option<i64>,
    last_client: u64,
    last: u64,
}

impl StampClock {
    /// Whether a state sampled at `client_us` is news. `newest`: no packet sent after it has been here. That alone isn't
    /// enough: the second copy of a state can be sent after the next state, and is an old place in a new packet. A clock
    /// that stands still or started again goes by the packets.
    pub fn is_news(&self, client_us: u64, newest: bool) -> bool {
        match self.offset {
            None => true,
            Some(_) if client_us > self.last_client => true,
            Some(_) => newest && (client_us == self.last_client || self.last_client - client_us > RESTART_US as u64),
        }
    }

    /// `client_us` is the moment stamped last.
    pub fn is_last(&self, client_us: u64) -> bool {
        self.offset.is_some() && client_us == self.last_client
    }

    /// The server time of something else the same sender sampled at `client_us`.
    pub fn convert(&self, client_us: u64, now_us: u64) -> u64 {
        match self.offset {
            Some(o) if (now_us as i64 - client_us as i64 - o).abs() < RESTART_US => ((client_us as i64 + o).max(0) as u64).min(now_us),
            _ => now_us,
        }
    }

    /// The server time of a state sampled at `client_us` that arrived at `now_us`. Never later than `now_us`,
    /// never earlier than the previous one.
    pub fn stamp(&mut self, client_us: u64, now_us: u64) -> u64 {
        let seen = now_us as i64 - client_us as i64;
        let offset = match self.offset {
            Some(o) if client_us > self.last_client && (seen - o).abs() < RESTART_US => {
                if seen < o { seen } else { o + (seen - o) / RISE_DIV }
            }
            _ => seen,
        };
        self.offset = Some(offset);
        self.last_client = client_us;
        let t = (client_us as i64 + offset).max(0) as u64;
        self.last = t.max(self.last).min(now_us);
        self.last
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uneven_arrivals_come_out_evenly_spaced() {
        let mut c = StampClock::default();
        let jitter = [0u64, 40_000, 5_000, 31_000, 0, 22_000, 48_000, 3_000];
        let t: Vec<u64> = (1..200u64).map(|i| c.stamp(i * 50_000, 9_000_000 + i * 50_000 + 30_000 + jitter[i as usize % 8])).collect();
        for w in t[16..].windows(2) {
            let gap = w[1] - w[0];
            assert!((48_000..=52_000).contains(&gap), "gap {gap}");
        }
    }

    #[test]
    fn a_restarted_or_stuck_sender_clock_falls_back_to_arrival() {
        let mut c = StampClock::default();
        assert_eq!(c.stamp(500_000_000, 1_000_000), 1_000_000);
        assert_eq!(c.stamp(10, 1_050_000), 1_050_000, "restarted");
        assert_eq!(c.stamp(10, 1_100_000), 1_100_000, "stands still");
    }

    #[test]
    fn never_in_the_future_and_never_backwards() {
        let mut c = StampClock::default();
        let a = c.stamp(1_000, 100_000);
        let b = c.stamp(2_000, 100_500);
        assert!(b >= a && b <= 100_500);
    }

    #[test]
    fn other_samples_share_the_clock() {
        let mut c = StampClock::default();
        assert_eq!(c.convert(5, 900), 900, "no state yet: the arrival");
        c.stamp(1_000_000, 5_010_000);
        assert_eq!(c.convert(1_100_000, 5_150_000), 5_110_000);
    }
}
