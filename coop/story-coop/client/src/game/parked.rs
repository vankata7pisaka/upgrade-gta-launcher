//! Which of the host's parked cars go into a report.
//!
//! They stand where they stood: each is said again only now and then, in turn, so that a street of two hundred does not
//! fill the host's uplink ten times a second and hold up what moves. One that has just stopped, or stands elsewhere
//! than was said, goes first: until that is heard, the other game has it still rolling.

use std::collections::HashMap;

use revived_proto::AmbientEntity;

/// Per report, on top of the ones with news. At ten reports a second all two hundred have been said within a second.
const IN_TURN: usize = 24;
/// Stands elsewhere than was said (m).
const MOVED_M: f64 = 0.1;
/// News goes out this often, as a report can get lost.
const SAY_NEWS: u8 = 2;

#[derive(Debug, Default)]
pub struct ParkedTurns {
    said: HashMap<u16, Said>,
    report: u64,
}

#[derive(Debug)]
struct Said {
    pos: [f64; 3],
    times: u8,
    /// The report it was last in.
    at: u64,
}

impl ParkedTurns {
    /// Those of `parked` (nearest first) for this report, at most `room`.
    pub fn pick(&mut self, parked: &[AmbientEntity], room: usize) -> Vec<AmbientEntity> {
        self.report += 1;
        let here: std::collections::HashSet<u16> = parked.iter().map(|e| e.key).collect();
        self.said.retain(|key, _| here.contains(key));
        // (no news, when it was last said, entity): news first, then whoever has waited longest, nearest first.
        let mut order: Vec<(bool, u64, &AmbientEntity)> = parked
            .iter()
            .map(|e| match self.said.get(&e.key) {
                Some(s) if (0..3).all(|i| (s.pos[i] - e.pos[i]).abs() < MOVED_M) => (s.times >= SAY_NEWS, s.at, e),
                _ => (false, 0, e),
            })
            .collect();
        order.sort_by_key(|(old, at, _)| (*old, *at));
        let news = order.iter().take_while(|(old, _, _)| !old).count();
        order.truncate(room.min(news + IN_TURN));
        order
            .into_iter()
            .map(|(_, _, e)| {
                let s = self.said.entry(e.key).or_insert(Said { pos: e.pos, times: 0, at: 0 });
                if (0..3).any(|i| (s.pos[i] - e.pos[i]).abs() >= MOVED_M) {
                    (s.pos, s.times) = (e.pos, 0);
                }
                s.times = s.times.saturating_add(1);
                s.at = self.report;
                *e
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn street(n: u16) -> Vec<AmbientEntity> {
        (0..n).map(|key| AmbientEntity { key, pos: [f64::from(key), 0.0, 0.0], ..Default::default() }).collect()
    }

    #[test]
    fn everyone_is_said_within_a_second_and_few_at_a_time() {
        let (mut t, all) = (ParkedTurns::default(), street(200));
        for _ in 0..4 {
            t.pick(&all, 168); // new to the other side
        }
        let mut last: HashMap<u16, u32> = HashMap::new();
        for report in 0..60u32 {
            let now = t.pick(&all, 168);
            assert_eq!(now.len(), IN_TURN);
            for e in now {
                let waited = last.insert(e.key, report).map_or(0, |l| report - l);
                assert!(waited <= 9, "#{} waited {waited} reports", e.key);
            }
        }
        assert_eq!(last.len(), 200);
    }

    #[test]
    fn one_that_just_stopped_or_was_shoved_comes_first_and_twice() {
        let (mut t, mut all) = (ParkedTurns::default(), street(200));
        for _ in 0..6 {
            t.pick(&all, 168);
        }
        all.push(AmbientEntity { key: 900, pos: [5.0, 5.0, 0.0], ..Default::default() });
        all[150].pos[1] = 0.4;
        for _ in 0..2 {
            let now: Vec<u16> = t.pick(&all, 168).iter().map(|e| e.key).collect();
            assert!(now[..2].contains(&900) && now[..2].contains(&150), "{now:?}");
        }
        assert!(t.pick(&all, 168).iter().all(|e| e.key != 900), "then it waits its turn");
    }

    #[test]
    fn a_full_report_leaves_none_out_for_good() {
        let (mut t, all) = (ParkedTurns::default(), street(100));
        let mut seen = std::collections::HashSet::new();
        for _ in 0..40 {
            let now = t.pick(&all, 8);
            assert_eq!(now.len(), 8);
            seen.extend(now.iter().map(|e| e.key));
        }
        assert_eq!(seen.len(), 100);
        assert!(t.pick(&[], 8).is_empty() && t.said.is_empty());
    }
}
