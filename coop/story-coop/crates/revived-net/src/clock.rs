//! NTP-style clock sync from Ping/Pong (docs/protocol.md kind 7/10).

use std::collections::VecDeque;

const SAMPLES: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sample {
    pub rtt_us: u64,
    /// Server clock minus local clock, µs.
    pub offset_us: i64,
}

#[derive(Default)]
pub struct ClockSync {
    samples: VecDeque<Sample>,
}

impl ClockSync {
    pub fn new() -> Self {
        Self::default()
    }

    /// `t0` = local time the Ping left, `t1` = server time in the Pong, `t3` = local time the Pong
    /// arrived. A Pong from before a local clock jump (t3 < t0) is ignored.
    pub fn add(&mut self, t0: u64, t1: u64, t3: u64) {
        if t3 < t0 {
            return;
        }
        let rtt_us = t3 - t0;
        let mid = t0 as i128 + rtt_us as i128 / 2;
        let offset_us = (t1 as i128 - mid) as i64;
        if self.samples.len() == SAMPLES {
            self.samples.pop_front();
        }
        self.samples.push_back(Sample { rtt_us, offset_us });
    }

    /// The best sample: the lowest round trip of the last 8 (least queueing noise).
    pub fn best(&self) -> Option<Sample> {
        self.samples.iter().copied().min_by_key(|s| s.rtt_us)
    }

    /// The server's clock now, given the local clock. `None` before the first Pong.
    pub fn server_time(&self, local_us: u64) -> Option<u64> {
        let s = self.best()?;
        Some((local_us as i64).saturating_add(s.offset_us).max(0) as u64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn symmetric_path_gives_exact_offset() {
        let mut c = ClockSync::new();
        assert!(c.server_time(0).is_none());
        // Server is 5 s ahead, 40 ms each way.
        c.add(1_000_000, 1_000_000 + 5_000_000 + 40_000, 1_080_000);
        assert_eq!(c.best().unwrap(), Sample { rtt_us: 80_000, offset_us: 5_000_000 });
        assert_eq!(c.server_time(2_000_000), Some(7_000_000));
    }

    #[test]
    fn lowest_rtt_wins_and_old_samples_roll_off() {
        let mut c = ClockSync::new();
        c.add(0, 5_000_000 + 10_000, 20_000); // clean, offset 5 s
        for i in 1..=7 {
            // Queued on the way back: rtt 200 ms, offset skewed low.
            let t0 = i * 1_000_000;
            c.add(t0, t0 + 5_000_000 + 10_000, t0 + 200_000);
        }
        assert_eq!(c.best().unwrap().offset_us, 5_000_000);
        c.add(9_000_000, 14_010_000, 9_200_000); // pushes the clean sample out
        assert_eq!(c.best().unwrap().rtt_us, 200_000);
        c.add(10, 0, 5); // clock went backwards: ignored
        assert_eq!(c.best().unwrap().rtt_us, 200_000);
    }
}
