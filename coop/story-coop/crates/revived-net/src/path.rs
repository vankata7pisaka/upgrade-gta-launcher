//! Recorded paths for revived-bot (and `REVIVED_RECORD` in the client).
//!
//! One keyframe per line, whitespace-separated, `#` starts a comment:
//! ```text
//! t x y z heading move [veh_model veh_type seat qx qy qz qw]
//! ```
//! `t` is seconds from the start (increasing), `x y z` world metres, `heading` radians, `move` the
//! `PlayerState.move` number (0 idle .. 6 fall). The seven optional fields put the player in a
//! vehicle at the same position, with rotation quaternion `qx qy qz qw`.
//! Velocities are not stored: they come from the neighbouring keyframes.

use std::f32::consts::{PI, TAU};
use std::fmt;

use revived_proto::{MoveMode, PlayerState, VehicleState};

#[derive(Clone, Debug, PartialEq)]
pub struct PathError {
    pub line: usize,
    pub msg: String,
}

impl fmt::Display for PathError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "line {}: {}", self.line, self.msg)
    }
}

impl std::error::Error for PathError {}

#[derive(Clone, Debug)]
pub struct Path {
    /// (seconds, state), strictly increasing in time.
    keys: Vec<(f64, PlayerState)>,
}

impl Path {
    pub fn parse(text: &str) -> Result<Self, PathError> {
        let mut keys: Vec<(f64, PlayerState)> = Vec::new();
        for (i, line) in text.lines().enumerate() {
            let line_no = i + 1;
            let err = |msg: String| PathError { line: line_no, msg };
            let body = line.split('#').next().unwrap_or("").trim();
            if body.is_empty() {
                continue;
            }
            let f: Vec<&str> = body.split_whitespace().collect();
            if f.len() != 6 && f.len() != 13 {
                return Err(err(format!("expected 6 or 13 fields, got {}", f.len())));
            }
            let num = |k: usize| f[k].parse::<f64>().map_err(|_| err(format!("field {} ({:?}) is not a number", k + 1, f[k])));
            let int = |k: usize| f[k].parse::<u32>().map_err(|_| err(format!("field {} ({:?}) is not a whole number", k + 1, f[k])));
            let t = num(0)?;
            if !t.is_finite() || t < 0.0 {
                return Err(err("time must be 0 or more".into()));
            }
            if let Some((prev, _)) = keys.last() {
                if t <= *prev {
                    return Err(err(format!("time {t} is not after {prev}")));
                }
            }
            let mut s = PlayerState {
                pos: [num(1)?, num(2)?, num(3)?],
                heading: num(4)? as f32,
                move_mode: MoveMode::from_u8(int(5)?.min(255) as u8).ok_or_else(|| err("move must be 0..6".into()))?,
                health: 200,
                ..Default::default()
            };
            if f.len() == 13 {
                let v = VehicleState {
                    model: int(6)?,
                    veh_type: int(7)?.min(255) as u8,
                    seat: int(8)?.min(255) as u8,
                    pos: s.pos,
                    rot: [num(9)? as f32, num(10)? as f32, num(11)? as f32, num(12)? as f32],
                    ..Default::default()
                };
                s.set_vehicle(Some(v));
            }
            keys.push((t, s));
        }
        if keys.is_empty() {
            return Err(PathError { line: 0, msg: "no keyframes".into() });
        }
        Ok(Self { keys })
    }

    /// A walk round a circle of `radius` m at `speed` m/s, centred on `centre`; for a bot with no file.
    pub fn circle(centre: [f64; 3], radius: f64, speed: f64) -> Self {
        let n = 36;
        let period = TAU as f64 * radius / speed;
        let keys = (0..=n)
            .map(|i| {
                let a = i as f64 / n as f64 * TAU as f64;
                let s = PlayerState {
                    pos: [centre[0] + radius * a.cos(), centre[1] + radius * a.sin(), centre[2]],
                    heading: wrap_angle((a + std::f64::consts::FRAC_PI_2) as f32),
                    move_mode: MoveMode::Walk,
                    health: 200,
                    ..Default::default()
                };
                (period * i as f64 / n as f64, s)
            })
            .collect();
        Self { keys }
    }

    /// Seconds from the first keyframe to the last.
    pub fn duration(&self) -> f64 {
        self.keys.last().unwrap().0 - self.keys[0].0
    }

    pub fn len(&self) -> usize {
        self.keys.len()
    }

    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }

    /// The state at `t` seconds after the start, looping. Position and heading are interpolated,
    /// velocity is the segment's slope, discrete fields come from the earlier keyframe.
    pub fn sample(&self, t: f64) -> PlayerState {
        let t0 = self.keys[0].0;
        if self.keys.len() == 1 {
            return self.keys[0].1;
        }
        let d = self.duration();
        let local = t0 + if d > 0.0 { t.rem_euclid(d) } else { 0.0 };
        let i = match self.keys.binary_search_by(|(k, _)| k.partial_cmp(&local).unwrap()) {
            Ok(i) => i.min(self.keys.len() - 2),
            Err(i) => i.saturating_sub(1).min(self.keys.len() - 2),
        };
        let (ta, a) = &self.keys[i];
        let (tb, b) = &self.keys[i + 1];
        let span = tb - ta;
        let u = ((local - ta) / span).clamp(0.0, 1.0);
        let mut s = *a;
        let vel = [0, 1, 2].map(|k| ((b.pos[k] - a.pos[k]) / span) as f32);
        for k in 0..3 {
            s.pos[k] = a.pos[k] + (b.pos[k] - a.pos[k]) * u;
        }
        s.vel = vel;
        s.heading = wrap_angle(a.heading + wrap_angle(b.heading - a.heading) * u as f32);
        if let (Some(mut va), Some(vb)) = (a.vehicle, b.vehicle) {
            va.pos = s.pos;
            va.vel = vel;
            let dot: f32 = (0..4).map(|k| va.rot[k] * vb.rot[k]).sum();
            let sign = if dot < 0.0 { -1.0 } else { 1.0 };
            let mut q: [f32; 4] = std::array::from_fn(|k| va.rot[k] + (sign * vb.rot[k] - va.rot[k]) * u as f32);
            let n = q.iter().map(|x| x * x).sum::<f32>().sqrt();
            if n > 0.0 {
                q.iter_mut().for_each(|x| *x /= n);
            }
            va.rot = q;
            s.set_vehicle(Some(va));
        } else if let Some(mut va) = a.vehicle {
            va.pos = s.pos;
            s.set_vehicle(Some(va));
        }
        s
    }

    /// Moves every keyframe by `d` metres.
    pub fn offset(&mut self, d: [f64; 3]) {
        for (_, s) in &mut self.keys {
            s.pos.iter_mut().zip(d).for_each(|(p, d)| *p += d);
            if let Some(v) = &mut s.vehicle {
                v.pos = s.pos;
            }
        }
    }
}

/// One line of a path file for `state` at `t` seconds (what `REVIVED_RECORD` writes).
pub fn format_line(t: f64, s: &PlayerState) -> String {
    let mut line = format!("{t:.3} {:.3} {:.3} {:.3} {:.4} {}", s.pos[0], s.pos[1], s.pos[2], s.heading, s.move_mode as u8);
    if let Some(v) = &s.vehicle {
        line += &format!(" {} {} {} {:.5} {:.5} {:.5} {:.5}", v.model, v.veh_type, v.seat, v.rot[0], v.rot[1], v.rot[2], v.rot[3]);
    }
    line
}

/// Wraps radians into (-π, π].
fn wrap_angle(a: f32) -> f32 {
    let w = (a + PI).rem_euclid(TAU) - PI;
    if w <= -PI {
        w + TAU
    } else {
        w
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILE: &str = "\
# recorded near the spawn
0.0  10 20 5  0.0  1
2.0  14 20 5  3.0  2   # comment after
4.0  14 24 5 -3.0  2 1234 1 0  0 0 0 1
6.0  14 28 5 -3.0  0 1234 1 0  0 0 0.7071 0.7071
";

    #[test]
    fn parses_and_interpolates() {
        let p = Path::parse(FILE).unwrap();
        assert_eq!(p.len(), 4);
        assert_eq!(p.duration(), 6.0);
        let s = p.sample(1.0);
        assert_eq!(s.pos, [12.0, 20.0, 5.0]);
        assert_eq!(s.vel, [2.0, 0.0, 0.0]);
        assert_eq!(s.move_mode, MoveMode::Walk);
        assert!(!s.in_vehicle());
        // 3.0 → -3.0 goes the short way through π.
        let h = p.sample(3.0).heading;
        assert!((h.abs() - PI).abs() < 0.01, "{h}");
        let v = p.sample(5.0);
        assert!(v.in_vehicle());
        let veh = v.vehicle.unwrap();
        assert_eq!((veh.model, veh.veh_type, veh.pos), (1234, 1, [14.0, 26.0, 5.0]));
        let n: f32 = veh.rot.iter().map(|x| x * x).sum();
        assert!((n - 1.0).abs() < 1e-5);
    }

    #[test]
    fn loops() {
        let p = Path::parse(FILE).unwrap();
        assert_eq!(p.sample(7.0).pos, p.sample(1.0).pos);
        assert_eq!(p.sample(0.0).pos, [10.0, 20.0, 5.0]);
    }

    #[test]
    fn errors_name_the_line() {
        assert_eq!(Path::parse("0 1 2 3 0 1\n0 1 2 3 0 1").unwrap_err().line, 2);
        assert_eq!(Path::parse("0 1 2 3 0").unwrap_err().line, 1);
        assert_eq!(Path::parse("0 1 2 x 0 1").unwrap_err().line, 1);
        assert_eq!(Path::parse("0 1 2 3 0 9").unwrap_err().line, 1);
        assert_eq!(Path::parse("# only a comment").unwrap_err().line, 0);
    }

    #[test]
    fn format_line_round_trips() {
        let p = Path::parse(FILE).unwrap();
        let text: String = [0.0, 1.0, 2.0, 4.0, 6.0].iter().map(|&t| format_line(t, &p.sample(t.min(5.999))) + "\n").collect();
        let q = Path::parse(&text).unwrap();
        for t in [0.0, 0.5, 1.0, 3.0, 4.5] {
            let (a, b) = (q.sample(t), p.sample(t));
            for k in 0..3 {
                assert!((a.pos[k] - b.pos[k]).abs() < 1e-2, "t={t} {:?} {:?}", a.pos, b.pos);
            }
        }
        assert!(q.sample(4.5).in_vehicle());
    }

    #[test]
    fn circle_stays_on_radius() {
        let mut p = Path::circle([100.0, 0.0, 0.0], 10.0, 1.5);
        p.offset([0.0, 0.0, 2.0]);
        for i in 0..50 {
            let s = p.sample(i as f64 * 0.7);
            let r = ((s.pos[0] - 100.0).powi(2) + s.pos[1].powi(2)).sqrt();
            assert!((r - 10.0).abs() < 0.1, "{r}");
            assert_eq!(s.pos[2], 2.0);
            let speed = (s.vel[0].powi(2) + s.vel[1].powi(2)).sqrt();
            assert!((speed - 1.5).abs() < 0.01);
        }
    }
}
