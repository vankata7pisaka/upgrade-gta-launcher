//! When the layer shows a frame it generated and the title's own behind it, on the card's clock: a generated picture is
//! made by the card well after the title's present (25 ms at 28 fps on an RX 6650 XT), so steps counted from the present
//! put the title's own picture 0 to 5 ms behind the generated one and left the screen still for the rest of the frame: 40
//! pictures a second that looked like 20 (24.12.2026). Here a frame's steps start when its generated picture is there.

use std::time::{Duration, Instant};

/// The longest frame time paced to.
const MOST: Duration = Duration::from_millis(250);

#[derive(Default)]
pub(crate) struct Pace {
    /// The time between the title's frames as the card makes them.
    frame: Option<Duration>,
    made: Option<Instant>,
    shown: Option<Instant>,
}

impl Pace {
    /// The pictures of a frame are there.
    pub(crate) fn made(&mut self, at: Instant) {
        let step = self.made.replace(at).map(|last| at.saturating_duration_since(last));
        let Some(step) = step.filter(|s| *s <= MOST) else {
            self.frame = None;
            return;
        };
        self.frame = Some(match self.frame {
            // (A frame time that changes a lot is followed at once, small changes slowly.)
            Some(f) if step < f * 2 && f < step * 2 => (f * 3 + step) / 4,
            Some(f) => (f + step) / 2,
            None => step,
        });
    }

    /// When picture `at` (0: the first generated one) of the `of` of a frame made at `made` is shown.
    pub(crate) fn due(&self, made: Instant, at: u32, of: u32) -> Instant {
        let step = self.frame.unwrap_or(Duration::ZERO) / of.max(1);
        let ideal = made + step * at;
        let Some(even) = self.shown.map(|s| s + step) else { return ideal };
        // Behind its frame's own steps: an even step less a third of what it is behind, so that a late one is made good
        // over the next few and not all at once.
        let behind = even.saturating_duration_since(ideal);
        if behind.is_zero() { ideal } else { even - (behind / 3).min(step / 2) }
    }

    /// A picture due at `due` was shown at `now`.
    pub(crate) fn shown(&mut self, due: Instant, now: Instant) {
        // (Woken a little late: the steps go on from when it was due.)
        self.shown = Some(if now.saturating_duration_since(due) < Duration::from_millis(3) { due } else { now });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The steps between shown pictures, for frames made at `made` (ms).
    fn steps(made: &[f64], of: u32) -> Vec<f64> {
        let t = Instant::now();
        let ms = |v: f64| t + Duration::from_secs_f64(v / 1000.0);
        let mut pace = Pace::default();
        let (mut now, mut seen, mut out) = (t, 0, Vec::new());
        let mut last: Option<Instant> = None;
        for m in made {
            for at in 0..of {
                // The pacer learns of every frame made by the time it looks.
                loop {
                    while seen < made.len() && ms(made[seen]) <= now.max(ms(*m)) {
                        pace.made(ms(made[seen]));
                        seen += 1;
                    }
                    let due = pace.due(ms(*m), at, of).max(now);
                    if seen < made.len() && ms(made[seen]) < due {
                        now = ms(made[seen]);
                        continue;
                    }
                    pace.shown(due, due);
                    if let Some(l) = last.replace(due) {
                        out.push(due.duration_since(l).as_secs_f64() * 1000.0);
                    }
                    now = due;
                    break;
                }
            }
        }
        out
    }

    #[test]
    fn a_slow_steady_game_is_shown_evenly() {
        for frame in [35.0, 55.0, 70.0] {
            let made: Vec<f64> = (0..40).map(|i| 100.0 + f64::from(i) * frame).collect();
            for (of, each) in [(2, frame / 2.0), (3, frame / 3.0)] {
                for s in &steps(&made, of)[8..] {
                    assert!((s - each).abs() < 1.0, "{frame} ms a frame, {of} pictures: a step of {s:.1}");
                }
            }
        }
    }

    #[test]
    fn uneven_frames_stay_apart_and_do_not_pile_up() {
        let wobble = [0.0, 9.0, -7.0, 4.0, -9.0, 8.0, -3.0, 6.0, -8.0, 1.0];
        let made: Vec<f64> = (0..120).map(|i| 100.0 + f64::from(i) * 55.0 + wobble[i as usize % 10]).collect();
        let s = steps(&made, 2);
        let worst = s[8..].iter().copied().fold(0.0, f64::max);
        let least = s[8..].iter().copied().fold(f64::MAX, f64::min);
        assert!(least > 13.0 && worst < 46.0, "steps of {least:.1} to {worst:.1} ms");
        // Shown no later in the end than the frames come.
        let last: f64 = s.iter().sum::<f64>() + 100.0;
        assert!(last - made[119] < 60.0, "{:.1} ms behind", last - made[119]);
    }

    #[test]
    fn a_change_of_speed_and_a_stall_are_followed() {
        let mut at = 100.0;
        let mut made = Vec::new();
        for i in 0..60 {
            made.push(at);
            at += if i < 20 { 30.0 } else if i == 40 { 700.0 } else { 60.0 };
        }
        let s = steps(&made, 2);
        for v in &s[60..78] {
            assert!((v - 30.0).abs() < 3.0, "a step of {v:.1}");
        }
        for v in &s[90..] {
            assert!((v - 30.0).abs() < 3.0, "a step of {v:.1} after the stall");
        }
    }
}
