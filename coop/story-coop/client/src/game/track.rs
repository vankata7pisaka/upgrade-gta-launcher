//! One of the host's cars or people over time.
//!
//! Everything the host shows (its player, the cars and the people) is drawn at one moment in the past, between the
//! two reports around it, so a car the host hits is where the host hit it. Drawn "as last heard", traffic ran
//! ahead of the host's player and jumped with every report.

use revived_net::motion::{arc, coast, is_jump, turn_rate};
use revived_proto::{ambient_flags as af, AmbientEntity};
use std::collections::VecDeque;

/// Reports kept: more than come in over the longest delay anything is drawn with (350 ms, one every 20 from a fast
/// game and the full reports in between).
const KEEP: usize = 32;
/// Not reported for this long: gone, even if the word that it is gone was lost.
const TTL_US: u64 = 2_000_000;
/// Parked cars are reported in turns.
const PARKED_TTL_US: u64 = 6_000_000;
/// A parked car that moves was still standing this long before the first report that says so: the host looks at every
/// car this often, and says at once when one has moved.
const SET_OFF_US: u64 = 100_000;

#[derive(Clone, Debug, Default)]
pub struct Track {
    samples: VecDeque<(u64, AmbientEntity)>,
    /// When the host said it no longer has it.
    gone_us: Option<u64>,
    /// How fast it turned at the last [`Track::sample`] (rad/s, counter-clockwise).
    turn: f32,
}

impl Track {
    /// A report from server time `t_us`. Returns true if the key now means another thing (another model): the copy
    /// made for the old one has to go.
    pub fn push(&mut self, t_us: u64, e: AmbientEntity) -> bool {
        if e.flags & af::GONE != 0 {
            if self.samples.back().is_none_or(|(t, _)| *t <= t_us) {
                self.gone_us.get_or_insert(t_us);
            }
            return false;
        }
        if self.gone_us.is_some_and(|g| t_us > g) {
            self.gone_us = None;
        }
        let another = self.samples.back().is_some_and(|(_, b)| b.model != 0 && e.model != 0 && b.model != e.model);
        if another {
            if self.samples.back().is_some_and(|(t, _)| *t > t_us) {
                return false; // a late report about the old one
            }
            self.samples.clear();
        }
        let i = self.samples.partition_point(|(t, _)| *t < t_us);
        if self.samples.get(i).is_some_and(|(t, _)| *t == t_us) {
            self.samples[i].1 = e;
        } else {
            self.samples.insert(i, (t_us, e));
        }
        while self.samples.len() > KEEP {
            self.samples.pop_front();
        }
        another
    }

    /// Over at `render_us`: the host no longer has it, or has not been heard about it for too long.
    pub fn ended(&self, render_us: u64) -> bool {
        let Some((last, e)) = self.samples.back() else { return true };
        let ttl = if e.flags & af::PARKED != 0 { PARKED_TTL_US } else { TTL_US };
        self.gone_us.is_some_and(|g| g <= render_us) || last + ttl < render_us
    }

    /// Server time of the newest report.
    pub fn newest_us(&self) -> Option<u64> {
        self.samples.back().map(|(t, _)| *t)
    }

    /// How fast it turns where it was last sampled.
    pub fn turn(&self) -> f32 {
        self.turn
    }

    /// Where and how it is at `render_us`.
    pub fn sample(&mut self, render_us: u64) -> Option<AmbientEntity> {
        while self.samples.len() >= 2 && self.samples[1].0 <= render_us {
            // Also when neither was ever drawn between: the bend goes on from here.
            self.turn = turn_between(&self.samples[0], &self.samples[1]);
            self.samples.pop_front();
        }
        let (mut t0, a) = *self.samples.front()?;
        if render_us <= t0 {
            self.turn = 0.0;
            return Some(a);
        }
        let Some(&(t1, b)) = self.samples.get(1) else {
            // Not heard from since: it goes on as it went, and then waits where it is.
            let mut e = a;
            if a.flags & (af::PARKED | af::DEAD) == 0 {
                let (secs, speed) = coast(render_us - t0);
                let (way, vel) = arc(a.vel, self.turn, secs);
                e.pos.iter_mut().zip(way).for_each(|(p, w)| *p += w);
                e.vel = vel.map(|v| v * speed);
                let (s, c) = (self.turn * secs as f32 * 0.5).sin_cos();
                (e.rot[2], e.rot[3]) = (a.rot[2] * c + a.rot[3] * s, a.rot[3] * c - a.rot[2] * s);
                if speed == 0.0 {
                    self.turn = 0.0;
                }
            }
            return Some(e);
        };
        // Parked cars are reported in turns, so the last word on one can be seconds old when it is hit. Drawn on its
        // way from then on, it had gone most of the way by the time the car that hits it got there.
        if a.flags & af::PARKED != 0 && b.flags & af::PARKED == 0 {
            t0 = t0.max(t1.saturating_sub(SET_OFF_US));
        }
        let span = (t1 - t0) as f64 / 1e6;
        if render_us <= t0 || is_jump(a.pos, b.pos, span) {
            self.turn = 0.0;
            return Some(a);
        }
        self.turn = turn_between(&(t0, a), &(t1, b));
        let f = (render_us - t0) as f64 / (t1 - t0) as f64;
        let mut e = a;
        for i in 0..3 {
            e.pos[i] = a.pos[i] + (b.pos[i] - a.pos[i]) * f;
            e.vel[i] = a.vel[i] + (b.vel[i] - a.vel[i]) * f as f32;
        }
        // Only the yaw half turns: the other two slots carry data (what a person does, a car's look).
        let sign = if a.rot[2] * b.rot[2] + a.rot[3] * b.rot[3] < 0.0 { -1.0 } else { 1.0 };
        let (z, w) = (a.rot[2] + (b.rot[2] * sign - a.rot[2]) * f as f32, a.rot[3] + (b.rot[3] * sign - a.rot[3]) * f as f32);
        let n = z.hypot(w);
        if n > 1e-4 {
            (e.rot[2], e.rot[3]) = (z / n, w / n);
        }
        Some(e)
    }
}

/// How fast it turned from one report to the next (rad/s): not from a parked one, which can be seconds old.
fn turn_between((t0, a): &(u64, AmbientEntity), (t1, b): &(u64, AmbientEntity)) -> f32 {
    let span = t1.saturating_sub(*t0) as f64 / 1e6;
    if is_jump(a.pos, b.pos, span) {
        return 0.0;
    }
    turn_rate(2.0 * a.rot[2].atan2(a.rot[3]), 2.0 * b.rot[2].atan2(b.rot[3]), span)
}

/// How soon a player at `me`, moving at `vel`, gets to see `at` up close, as a distance: from where they are or
/// where they will be within 4 s, whichever is nearer. Copies are made in this order.
pub fn closeness(me: [f32; 3], vel: [f32; 3], at: [f64; 3]) -> f32 {
    let d = |t: f32| (0..3).map(|i| (at[i] as f32 - me[i] - vel[i] * t).powi(2)).sum::<f32>().sqrt();
    (0..=4).map(|t| d(t as f32) + t as f32 * 4.0).fold(f32::INFINITY, f32::min)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A car that speeds up, takes a bend and brakes to a stop.
    fn truth(us: u64) -> ([f64; 3], [f32; 3], f64) {
        let t = us as f64 / 1e6;
        let step = 0.001;
        let (mut x, mut y, mut h, mut v, mut s) = (0.0f64, 0.0f64, 0.0f64, 0.0f64, 0.0);
        while s < t {
            let acc = if s < 5.0 { 4.0 } else if s < 10.0 { 0.0 } else if v > 0.0 { -8.0 } else { 0.0 };
            v = (v + acc * step).max(0.0);
            if (6.0..8.0).contains(&s) {
                h += 0.6 * step;
            }
            x += -h.sin() * v * step;
            y += h.cos() * v * step;
            s += step;
        }
        ([x, y, 0.0], [(-h.sin() * v) as f32, (h.cos() * v) as f32, 0.0], h)
    }

    fn entity(us: u64) -> AmbientEntity {
        let (pos, vel, h) = truth(us);
        AmbientEntity { model: 1, pos, vel, rot: [3.0, 4.0, (h / 2.0).sin() as f32, (h / 2.0).cos() as f32], flags: af::DRIVEN, ..Default::default() }
    }

    #[test]
    fn a_car_is_drawn_on_the_path_it_drove() {
        let mut tr = Track::default();
        let (mut next, mut worst) = (0u64, 0.0f64);
        // Reports every 107 ms that take 20 to 70 ms; drawn 220 ms late, 60 times a second.
        let mut wire: Vec<(u64, u64)> = (0..140u64).map(|i| (i * 107_000 + 20_000 + i * 7_919 % 50_000, i * 107_000)).collect();
        wire.sort();
        let mut i = 0;
        while next < 14_000_000 {
            while i < wire.len() && wire[i].0 <= next {
                tr.push(wire[i].1, entity(wire[i].1));
                i += 1;
            }
            if let (Some(render), true) = (next.checked_sub(220_000), next > 400_000) {
                let e = tr.sample(render).unwrap();
                let (p, _, _) = truth(render);
                worst = worst.max((e.pos[0] - p[0]).hypot(e.pos[1] - p[1]));
                assert_eq!(e.rot[..2], [3.0, 4.0], "data slots are passed on as they are");
            }
            next += 16_667;
        }
        assert!(worst < 0.06, "off the path by {worst} m");
    }

    #[test]
    fn gone_is_gone_at_its_moment_and_can_come_back() {
        let mut tr = Track::default();
        tr.push(1_000_000, entity(0));
        tr.push(1_100_000, AmbientEntity { flags: af::GONE, ..entity(0) });
        assert!(!tr.ended(1_050_000), "still there on the shared timeline");
        assert!(tr.ended(1_100_000));
        tr.push(1_200_000, entity(0));
        assert!(!tr.ended(1_200_000));
        assert!(tr.ended(1_200_000 + TTL_US + 1), "silence ends it too");
    }

    #[test]
    fn a_reused_key_is_another_thing_and_a_jump_is_not_driven() {
        let mut tr = Track::default();
        assert!(!tr.push(0, entity(0)));
        assert!(tr.push(100_000, AmbientEntity { model: 2, ..entity(0) }));
        assert!(!tr.push(50_000, entity(0)), "late word about the old one changes nothing");
        assert_eq!(tr.sample(100_000).unwrap().model, 2);
        tr.push(200_000, AmbientEntity { model: 2, pos: [500.0, 0.0, 0.0], ..entity(0) });
        assert!(tr.sample(199_000).unwrap().pos[0] < 1.0);
        assert_eq!(tr.sample(200_000).unwrap().pos[0], 500.0);
    }

    /// The host hits a parked car that was last reported 2 s before. It stands until then, and goes when it is hit.
    #[test]
    fn a_parked_car_does_not_move_before_it_is_hit() {
        let mut tr = Track::default();
        let parked = AmbientEntity { model: 1, flags: af::PARKED, rot: [0.0, 0.0, 0.0, 1.0], ..Default::default() };
        let hit = 2_000_000;
        tr.push(0, parked);
        let at = |t: u64| AmbientEntity { pos: [(t - hit) as f64 * 10.0 / 1e6, 0.0, 0.0], vel: [10.0, 0.0, 0.0], flags: 0, ..parked };
        for t in [hit + 60_000, hit + 110_000] {
            tr.push(t, at(t));
        }
        for t in (1_000_000..hit - 40_000).step_by(10_000) {
            assert_eq!(tr.sample(t).unwrap().pos[0], 0.0, "{} ms before the hit", (hit - t) / 1000);
        }
        assert!(tr.sample(hit).unwrap().pos[0] < 0.3);
        assert!((tr.sample(hit + 85_000).unwrap().pos[0] - 0.85).abs() < 0.01);
    }

    /// With 8 kept, what was drawn 350 ms late had lost the reports around that moment and ran 100 ms ahead.
    #[test]
    fn what_is_drawn_as_late_as_can_be_still_has_its_reports() {
        let late = revived_net::MAX_DELAY_US;
        let mut tr = Track::default();
        for t in (0..3_000_000u64).step_by(20_000) {
            tr.push(t, AmbientEntity { model: 1, pos: [t as f64 * 20.0 / 1e6, 0.0, 0.0], vel: [20.0, 0.0, 0.0], ..Default::default() });
            if t > 1_000_000 {
                let x = tr.sample(t - late).unwrap().pos[0];
                assert!((x - (t - late) as f64 * 20.0 / 1e6).abs() < 0.01, "{x} at {t}");
            }
        }
    }

    #[test]
    fn in_a_bend_without_news_it_stays_in_the_bend() {
        let mut tr = Track::default();
        tr.push(6_900_000, entity(6_900_000));
        tr.push(7_000_000, entity(7_000_000));
        tr.sample(6_990_000);
        let e = tr.sample(7_100_000).unwrap();
        let (want, _, h) = truth(7_100_000);
        assert!((e.pos[0] - want[0]).hypot(e.pos[1] - want[1]) < 0.03, "{:?} {want:?}", e.pos);
        assert!((2.0 * f64::from(e.rot[2]).atan2(f64::from(e.rot[3])) - h).abs() < 0.005);
        assert!((tr.turn() - 0.6).abs() < 0.01);
        tr.sample(9_000_000);
        assert_eq!(tr.turn(), 0.0);
    }

    #[test]
    fn without_news_it_stops_instead_of_driving_on() {
        let mut tr = Track::default();
        tr.push(0, AmbientEntity { model: 1, vel: [20.0, 0.0, 0.0], ..Default::default() });
        assert_eq!(tr.sample(100_000).unwrap().pos[0], 2.0);
        let late = tr.sample(1_000_000).unwrap();
        assert_eq!((late.pos[0], late.vel), (6.0, [0.0; 3]));
    }

    #[test]
    fn what_is_ahead_of_a_fast_car_comes_first() {
        let v = [0.0, 30.0, 0.0];
        let ahead = closeness([0.0; 3], v, [0.0, 100.0, 0.0]);
        let behind = closeness([0.0; 3], v, [0.0, -40.0, 0.0]);
        assert!(ahead < behind, "{ahead} {behind}");
        assert!(closeness([0.0; 3], [0.0; 3], [0.0, 10.0, 0.0]) < closeness([0.0; 3], [0.0; 3], [0.0, 11.0, 0.0]));
    }
}
