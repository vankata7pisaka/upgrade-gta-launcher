//! Where something that moves goes between and after the reports about it. Shared by the players (`interp`) and the
//! host's traffic (the client's `track`), so a car beside a player's car keeps its place beside it.

/// Not heard of: it goes on as it went for this long, then slows down and stands from [`STOP_US`] on (0.3 s of
/// its way in all). Stopped dead at the limit instead, every late packet was a jolt. With the delay (30 ms on a good
/// link) it covers a hitch of a quarter of a second in the other game without slowing down.
const COAST_US: u64 = 230_000;
pub const STOP_US: u64 = 370_000;

/// Further between two reports than anything drives (m/s): put somewhere else, not driven there.
const JUMP_MPS: f64 = 120.0;
const JUMP_SLACK_M: f64 = 3.0;

/// Turning faster than this (rad/s) is a spin or a bad reading, not a bend to follow.
const MAX_TURN: f32 = 3.0;

/// `dt_us` after the last report: how many seconds' way it has gone, and its speed as a share of what it was.
pub fn coast(dt_us: u64) -> (f64, f32) {
    let (full, end) = (COAST_US as f64 / 1e6, STOP_US as f64 / 1e6);
    let t = (dt_us as f64 / 1e6).min(end);
    if t <= full {
        return (t, 1.0);
    }
    let (over, span) = (t - full, end - full);
    (full + over - over * over / (2.0 * span), ((span - over) / span) as f32)
}

/// The way `vel` goes in `secs` while turning at `turn` rad/s (counter-clockwise), and the velocity at its end.
pub fn arc(vel: [f32; 3], turn: f32, secs: f64) -> ([f64; 3], [f32; 3]) {
    let v = vel.map(f64::from);
    let angle = f64::from(turn) * secs;
    if angle.abs() < 1e-4 {
        return (v.map(|v| v * secs), vel);
    }
    let (sin, cos) = angle.sin_cos();
    let (along, across) = (sin / f64::from(turn), (1.0 - cos) / f64::from(turn));
    (
        [v[0] * along - v[1] * across, v[1] * along + v[0] * across, v[2] * secs],
        [(v[0] * cos - v[1] * sin) as f32, (v[1] * cos + v[0] * sin) as f32, vel[2]],
    )
}

/// How fast a heading (radians) turned from `a` to `b` in `secs`, the short way round.
pub fn turn_rate(a: f32, b: f32, secs: f64) -> f32 {
    use std::f32::consts::{PI, TAU};
    let d = (b - a + PI).rem_euclid(TAU) - PI;
    ((f64::from(d) / secs.max(1e-3)) as f32).clamp(-MAX_TURN, MAX_TURN)
}

/// From `a` to `b` in `secs`: a teleport, not a drive.
pub fn is_jump(a: [f64; 3], b: [f64; 3], secs: f64) -> bool {
    let d2: f64 = (0..3).map(|i| (b[i] - a[i]).powi(2)).sum();
    d2.sqrt() > JUMP_MPS * secs + JUMP_SLACK_M
}

/// How fast the drawn moment runs against the clock (1 = as fast). While the delay grows or shrinks everything is
/// shown a little slower or faster, and a copy told the speed of the original runs ahead of its place or falls behind.
#[derive(Clone, Copy, Debug, Default)]
pub struct Pace {
    last: Option<(u64, u64)>,
    pace: Option<f32>,
}

impl Pace {
    /// `render_us` is drawn at `now_us`.
    pub fn at(&mut self, now_us: u64, render_us: u64) -> f32 {
        if let Some((now, render)) = self.last.replace((now_us, render_us)) {
            let dt = now_us.saturating_sub(now);
            if (1..250_000).contains(&dt) {
                self.pace = Some((render_us.saturating_sub(render) as f32 / dt as f32).clamp(0.5, 1.5));
            } else if dt > 0 {
                self.pace = None;
            }
        }
        self.pace.unwrap_or(1.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coasting_slows_down_without_a_jolt_and_then_stands() {
        let (mut last, mut gone) = (1.0f32, 0.0f64);
        for us in (0..600_000).step_by(1_000) {
            let (way, speed) = coast(us);
            assert!(last - speed < 0.01 && speed <= last, "at {us}");
            assert!((way - gone - f64::from(last + speed) * 0.0005).abs() < 1e-5 || us == 0, "the way fits the speed at {us}");
            (last, gone) = (speed, way);
        }
        assert_eq!(last, 0.0);
        assert!((gone - 0.3).abs() < 1e-9);
    }

    #[test]
    fn a_bend_is_followed_not_left() {
        // 20 m/s on a circle of 40 m: 0.5 rad/s, counter-clockwise, starting north.
        let (way, vel) = arc([0.0, 20.0, 0.0], 0.5, 1.0);
        assert!((way[0] - -40.0 * (1.0 - 0.5f64.cos())).abs() < 1e-9 && (way[1] - 40.0 * 0.5f64.sin()).abs() < 1e-9, "{way:?}");
        assert!((vel[0].hypot(vel[1]) - 20.0).abs() < 1e-4 && vel[0] < 0.0);
        assert_eq!(arc([3.0, 4.0, 1.0], 0.0, 2.0), ([6.0, 8.0, 2.0], [3.0, 4.0, 1.0]));
    }

    #[test]
    fn turns_go_the_short_way_and_teleports_are_told_from_driving() {
        assert!((turn_rate(3.1, -3.1, 0.1) - (std::f32::consts::TAU - 6.2) / 0.1).abs() < 1e-3);
        assert_eq!(turn_rate(0.0, 3.0, 0.1), MAX_TURN);
        assert!(!is_jump([0.0; 3], [4.0, 0.0, 0.0], 0.05) && is_jump([0.0; 3], [40.0, 0.0, 0.0], 0.05));
    }

    #[test]
    fn the_pace_is_what_the_drawn_moment_does() {
        let mut p = Pace::default();
        assert_eq!(p.at(1_000_000, 900_000), 1.0);
        assert!((p.at(1_020_000, 918_000) - 0.9).abs() < 1e-6);
        assert!((p.at(1_020_000, 918_000) - 0.9).abs() < 1e-6, "asked twice in one frame");
        assert_eq!(p.at(9_000_000, 8_900_000), 1.0, "after a pause");
    }
}
