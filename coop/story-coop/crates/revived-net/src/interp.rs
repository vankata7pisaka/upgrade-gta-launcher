//! Interpolation buffer for one remote player (blueprint §6 "Smoothing").
//!
//! Remote players are drawn `delay` behind the server clock, between the two snapshots around that
//! time. Past the newest snapshot they extrapolate along their velocity for up to
//! `max_extrapolation`, then freeze.

use std::collections::VecDeque;

use revived_proto::{PlayerState, VehicleState};

use crate::motion::{arc, coast, is_jump, turn_rate, Pace};

/// The delay until enough has arrived to know what the link needs.
pub const DEFAULT_DELAY_US: u64 = 100_000;
/// Nothing heard for longer than this: the player counts as lost (and comes to a stop, see `motion::coast`).
pub const DEFAULT_MAX_EXTRAPOLATION_US: u64 = 250_000;
/// What the delay learns stays within these. (15 ms at least until 0.12.0: 40 cm of a car's way that nothing was won by.)
pub const MIN_DELAY_US: u64 = 0;
pub const MAX_DELAY_US: u64 = 200_000;
/// Kept on top of the waits it covers.
const DELAY_MARGIN_US: u64 = 5_000;
/// Drawn up to this much sooner than the updates ask for, going on from the newest one until the next is here. 20 ms until
/// 0.10.0: both players then saw each other 160 to 220 ms late over a ping of 39 ms (22.12.2026), as their games' own hitches
/// ask for that much. On such a link 80 ms brings the other's car from 2.5 m to about 1.3 m of where it really is; it costs
/// some evenness when a hitch comes (`client/tests/net_quality.rs`). Who brakes at 8 m/s² is 3 cm off for it.
pub const AHEAD_US: u64 = 80_000;
/// The same for what drives. A car can't turn on the spot: 150 ms further on it is 9 cm off when it brakes at 8 m/s²,
/// while 100 ms late at 30 m/s it is 3 m behind its place, and so is its dot on the map (23.12.2026: Gosheto's car was
/// drawn 80 to 140 ms late over a ping of 35 ms, as games at 20 to 25 frames a second ask for that much).
pub const AHEAD_DRIVING_US: u64 = 160_000;
/// A longer wait than this is a pause or a lost link, not jitter: the delay doesn't follow it.
const MAX_JITTER_US: u64 = 600_000;
/// The waits looked at (4 to 6 s of them), and how many of the longest are passed over. One hitch of the other game
/// or one late packet is over by the time it is seen: waiting longer afterwards mends nothing, and it kept everything
/// a third of a second late for the next ten. Games that run at 20 to 25 frames a second hang for a moment far more often
/// than 3 times in 128: over a ping of 46 ms both players were then drawn 250 to 350 ms late all evening. What comes
/// later than the delay is gone ahead for, which costs a few centimetres (`net_quality.rs`, "1 frame in 12 long").
const WAITS: usize = 128;
const PASSED_OVER: usize = 13;
/// Fewer waits than this say nothing yet.
const ENOUGH: usize = 10;
/// How fast the delay moves, per microsecond of sampling: things are shown 10 % slower while it grows (late updates
/// show at once) and 5 % faster while it shrinks, never backwards.
const GROW_DIV: u64 = 10;
const SHRINK_DIV: u64 = 20;
/// Nearer to what it should be it moves slower, as if to get there in this time (µs), but never slower than 1 in
/// [`LEAST_DIV`]. What a link asks for goes up and down by a few ms all the time: followed at full speed, everything
/// changed between 10 % slower and 5 % faster with it, at 25 m/s a jolt of 4 m/s.
const GROW_IN_US: u64 = 600_000;
const SHRINK_IN_US: u64 = 2_000_000;
const LEAST_DIV: u64 = 200;
const CAPACITY: usize = 32;

/// Where a sample came from, for logs and for dimming a tag.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SampleKind {
    /// Between two snapshots, or past the newest one by no more than was meant (`LinkDelay::ahead_us`).
    Interpolated,
    /// Before the oldest snapshot we hold (just joined): the oldest one as is.
    Oldest,
    /// Further past the newest snapshot (the next one is late), moving along its velocity.
    Extrapolated,
    /// Past the newest snapshot by more than the extrapolation limit: coming to a stop, or standing.
    Frozen,
}

/// How far behind the server clock something is drawn, learnt from how its updates arrive.
#[derive(Clone, Copy, Debug)]
pub struct LinkDelay {
    pub delay_us: u64,
    /// Never less than this: what belongs on one timeline (the host's player and its traffic) shares the larger
    /// delay of the two.
    pub floor_us: u64,
    /// How far past the newest update it may be drawn ([`AHEAD_US`], or [`AHEAD_DRIVING_US`]).
    pub ahead_us: u64,
    /// The last [`WAITS`] waits for a fresh update (µs), in turn, and how many there were.
    waits: [u32; WAITS],
    seen: usize,
    /// What they ask for.
    need_us: u64,
    last_sample_us: Option<u64>,
}

impl Default for LinkDelay {
    fn default() -> Self {
        Self { delay_us: DEFAULT_DELAY_US, floor_us: 0, ahead_us: AHEAD_US, waits: [0; WAITS], seen: 0, need_us: DEFAULT_DELAY_US, last_sample_us: None }
    }
}

impl LinkDelay {
    /// An update newer than the newest one held so far (from server time `newest_us`) arrived at `now_us`.
    pub fn arrived(&mut self, newest_us: u64, now_us: u64) {
        let wait = now_us.saturating_sub(newest_us);
        if wait > MAX_JITTER_US {
            return;
        }
        self.waits[self.seen % WAITS] = wait as u32;
        self.seen += 1;
        let n = self.seen.min(WAITS);
        if n >= ENOUGH {
            let mut sorted = self.waits;
            let at = n - 1 - n * PASSED_OVER / WAITS;
            self.need_us = u64::from(*sorted[..n].select_nth_unstable(at).1) + DELAY_MARGIN_US;
            self.need_us = self.need_us.saturating_sub(self.ahead_us);
        }
    }

    /// Moves the delay towards what the link needs, and returns it.
    pub fn follow(&mut self, now_us: u64) -> u64 {
        let elapsed = self.last_sample_us.map_or(0, |t| now_us.saturating_sub(t));
        self.last_sample_us = Some(now_us);
        let want = self.need_us.max(self.floor_us).clamp(MIN_DELAY_US, MAX_DELAY_US);
        let gap = want.abs_diff(self.delay_us);
        let step = |most: u64, within: u64| (gap * elapsed / within).clamp(elapsed / LEAST_DIV, elapsed / most).min(gap);
        if want > self.delay_us {
            self.delay_us += step(GROW_DIV, GROW_IN_US);
        } else {
            self.delay_us -= step(SHRINK_DIV, SHRINK_IN_US);
        }
        self.delay_us
    }
}

pub struct InterpBuffer {
    snaps: VecDeque<(u64, PlayerState)>,
    pub link: LinkDelay,
    pub max_extrapolation_us: u64,
    pace: Pace,
    /// How fast their car turned last (rad/s).
    turn: f32,
}

impl Default for InterpBuffer {
    fn default() -> Self {
        Self::new()
    }
}

impl InterpBuffer {
    pub fn new() -> Self {
        Self {
            snaps: VecDeque::with_capacity(CAPACITY),
            link: LinkDelay::default(),
            max_extrapolation_us: DEFAULT_MAX_EXTRAPOLATION_US,
            pace: Pace::default(),
            turn: 0.0,
        }
    }

    /// [`push`](Self::push) for a snapshot that arrived at `server_now_us`: also learns how far behind the
    /// server clock this player has to be drawn so the next snapshot is there before it is needed. With a
    /// fixed 100 ms a friend across the internet ran out of snapshots several times a second, and their car
    /// stopped and caught up each time.
    pub fn push_at(&mut self, t_us: u64, state: PlayerState, server_now_us: u64) {
        if let Some(newest) = self.newest_time().filter(|n| t_us > *n) {
            self.link.ahead_us = if state.vehicle.is_some() { AHEAD_DRIVING_US } else { AHEAD_US };
            self.link.arrived(newest, server_now_us);
        }
        self.push(t_us, state);
    }


    pub fn len(&self) -> usize {
        self.snaps.len()
    }

    pub fn is_empty(&self) -> bool {
        self.snaps.is_empty()
    }

    /// Server time of the newest snapshot held.
    pub fn newest_time(&self) -> Option<u64> {
        self.snaps.back().map(|(t, _)| *t)
    }

    /// Adds a snapshot taken at server time `t_us` (Snapshot time − age). Out-of-order snapshots
    /// are slotted in; a duplicate time, or one older than everything held when full, is dropped.
    pub fn push(&mut self, t_us: u64, state: PlayerState) {
        let i = self.snaps.partition_point(|(t, _)| *t < t_us);
        if self.snaps.get(i).is_some_and(|(t, _)| *t == t_us) {
            return;
        }
        if self.snaps.len() == CAPACITY {
            if i == 0 {
                return;
            }
            self.snaps.pop_front();
            self.snaps.insert(i - 1, (t_us, state));
        } else {
            self.snaps.insert(i, (t_us, state));
        }
    }

    /// The state to draw at `server_now_us` (the synced server clock now), with the velocity it has as it is drawn
    /// and, in `vehicle.angvel`, how fast the car turns (no game sends that). Also drops snapshots no longer needed.
    pub fn sample(&mut self, server_now_us: u64) -> Option<(PlayerState, SampleKind)> {
        let t = server_now_us.saturating_sub(self.link.follow(server_now_us));
        let pace = self.pace.at(server_now_us, t);
        // Keep exactly one snapshot at or before t.
        while self.snaps.len() >= 2 && self.snaps[1].0 <= t {
            // Also when neither was ever drawn between: the bend goes on from here.
            self.turn = turn_between(&self.snaps[0], &self.snaps[1]);
            self.snaps.pop_front();
        }
        let (t0, s0) = *self.snaps.front()?;
        let (mut s, kind) = if t < t0 {
            (s0, SampleKind::Oldest)
        } else if let Some(&(t1, s1)) = self.snaps.get(1) {
            let secs = (t1 - t0) as f64 / 1e6;
            self.turn = turn_between(&(t0, s0), &(t1, s1));
            // Put somewhere else (Reunite, a respawn): there at that moment, not flown there.
            let jumps = is_jump(s0.pos, s1.pos, secs);
            let s = if jumps { s0 } else { lerp_state(&s0, &s1, (t - t0) as f64 / (t1 - t0) as f64) };
            (s, SampleKind::Interpolated)
        } else {
            let dt = t - t0;
            let kind = match dt {
                _ if dt <= self.link.ahead_us => SampleKind::Interpolated,
                _ if dt > self.max_extrapolation_us => SampleKind::Frozen,
                _ => SampleKind::Extrapolated,
            };
            (extrapolate(&s0, self.turn, dt), kind)
        };
        s.vel = s.vel.map(|v| v * pace);
        if let Some(v) = s.vehicle.as_mut() {
            v.vel = v.vel.map(|v| v * pace);
            let moving = v.vel.iter().any(|v| *v != 0.0);
            v.angvel = [0.0, 0.0, if moving { self.turn * pace } else { 0.0 }];
        }
        Some((s, kind))
    }
}

/// `s`, drawn a moment ago, as it is `dt_us` later. (The samples are handed to the game by a loop of their own, up to
/// a frame or two late, while traffic is drawn for the very frame: the host's car shook against the cars around it.)
pub fn drawn_later(s: &PlayerState, dt_us: u64) -> PlayerState {
    extrapolate(s, s.vehicle.map_or(0.0, |v| v.angvel[2]), dt_us.min(100_000))
}

/// How fast their car turned from one snapshot to the next (rad/s).
fn turn_between((t0, a): &(u64, PlayerState), (t1, b): &(u64, PlayerState)) -> f32 {
    let secs = t1.saturating_sub(*t0) as f64 / 1e6;
    match (&a.vehicle, &b.vehicle) {
        // After a jump the two headings have nothing to do with each other.
        (Some(x), Some(y)) if !is_jump(a.pos, b.pos, secs) => turn_rate(yaw_of(x.rot), yaw_of(y.rot), secs),
        _ => 0.0,
    }
}

/// The turn about the vertical in a rotation (0 = north, counter-clockwise).
fn yaw_of(q: [f32; 4]) -> f32 {
    (2.0 * (q[3] * q[2] + q[0] * q[1])).atan2(1.0 - 2.0 * (q[1] * q[1] + q[2] * q[2]))
}

/// `q` turned by `angle` about the vertical.
fn turned(q: [f32; 4], angle: f32) -> [f32; 4] {
    let (s, c) = (angle * 0.5).sin_cos();
    [c * q[0] - s * q[1], c * q[1] + s * q[0], c * q[2] + s * q[3], c * q[3] - s * q[2]]
}

fn lerp(a: f64, b: f64, t: f64) -> f64 {
    a + (b - a) * t
}

fn lerp3_f64(a: [f64; 3], b: [f64; 3], t: f64) -> [f64; 3] {
    [lerp(a[0], b[0], t), lerp(a[1], b[1], t), lerp(a[2], b[2], t)]
}

fn lerp3_f32(a: [f32; 3], b: [f32; 3], t: f64) -> [f32; 3] {
    let t = t as f32;
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t]
}

/// Heading the short way round, result in (-π, π].
fn lerp_angle(a: f32, b: f32, t: f64) -> f32 {
    use std::f32::consts::{PI, TAU};
    let mut d = (b - a) % TAU;
    if d > PI {
        d -= TAU;
    } else if d < -PI {
        d += TAU;
    }
    let mut r = (a + d * t as f32) % TAU;
    if r > PI {
        r -= TAU;
    } else if r <= -PI {
        r += TAU;
    }
    r
}

/// Normalised lerp, flipping `b` onto `a`'s hemisphere.
fn nlerp_quat(a: [f32; 4], b: [f32; 4], t: f64) -> [f32; 4] {
    let dot: f32 = (0..4).map(|i| a[i] * b[i]).sum();
    let sign = if dot < 0.0 { -1.0 } else { 1.0 };
    let t = t as f32;
    let mut q = [0.0f32; 4];
    for i in 0..4 {
        q[i] = a[i] + (b[i] * sign - a[i]) * t;
    }
    let n = q.iter().map(|x| x * x).sum::<f32>().sqrt();
    if n < 1e-6 {
        return a;
    }
    q.map(|x| x / n)
}

/// Continuous fields blend; discrete ones (flags, model, move mode, ...) come from the older
/// snapshot until the newer one is reached. A vehicle part blends only if both sides have one.
fn lerp_state(a: &PlayerState, b: &PlayerState, t: f64) -> PlayerState {
    // A respawn starts a new trajectory. Keep the last corpse state until its
    // replacement reaches the render clock, even if the spawn is across town.
    if a.has(revived_proto::flags::DEAD) && !b.has(revived_proto::flags::DEAD) {
        return *a;
    }
    let mut s = *a;
    s.pos = lerp3_f64(a.pos, b.pos, t);
    s.heading = lerp_angle(a.heading, b.heading, t);
    s.vel = lerp3_f32(a.vel, b.vel, t);
    // B117: the aim direction blends only if both sides have one (yaw the short way).
    if let (Some([ya, pa]), Some([yb, pb])) = (a.aim, b.aim) {
        s.aim = Some([lerp_angle(ya, yb, t), pa + (pb - pa) * t as f32]);
    }
    if let (Some(va), Some(vb)) = (&a.vehicle, &b.vehicle) {
        s.vehicle = Some(VehicleState {
            pos: lerp3_f64(va.pos, vb.pos, t),
            rot: nlerp_quat(va.rot, vb.rot, t),
            vel: lerp3_f32(va.vel, vb.vel, t),
            angvel: lerp3_f32(va.angvel, vb.angvel, t),
            steer: va.steer + (vb.steer - va.steer) * t as f32,
            ..*va
        });
    }
    s
}

fn extrapolate(s: &PlayerState, turn: f32, dt_us: u64) -> PlayerState {
    let (secs, speed) = coast(dt_us);
    let go = |pos: &mut [f64; 3], vel: &mut [f32; 3], turn: f32| {
        let (way, end) = arc(*vel, turn, secs);
        pos.iter_mut().zip(way).for_each(|(p, w)| *p += w);
        *vel = end.map(|v| v * speed);
    };
    let mut out = *s;
    match out.vehicle.as_mut() {
        Some(v) => {
            go(&mut v.pos, &mut v.vel, turn);
            v.rot = turned(v.rot, turn * secs as f32);
            go(&mut out.pos, &mut out.vel, turn);
            out.heading += turn * secs as f32;
        }
        None => go(&mut out.pos, &mut out.vel, 0.0),
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A player at 20 m/s on a link that takes 120 ms and up to 60 ms of jitter, 20 snapshots a second.
    /// Counts samples past the newest snapshot once the delay had 5 s to settle, and the worst step back.
    fn uneven_link(learn: bool) -> (u32, f64) {
        let mut b = InterpBuffer::new();
        let (mut arrivals, mut seed) = (Vec::new(), 7u64);
        for i in 0..400u64 {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            arrivals.push((i * 50_000 + 120_000 + (seed >> 33) % 60_000, i * 50_000));
        }
        arrivals.sort();
        let (mut next, mut missed, mut back, mut last) = (0, 0, 0.0f64, f64::MIN);
        for now in (60_000..20_000_000u64).step_by(16_667) {
            while next < arrivals.len() && arrivals[next].0 <= now {
                let t = arrivals[next].1;
                let state = at(t as f64 * 20.0 / 1e6, 20.0);
                if learn { b.push_at(t, state, now) } else { b.push(t, state) }
                next += 1;
            }
            let Some((s, kind)) = b.sample(now) else { continue };
            back = back.max(last - s.pos[0]);
            last = s.pos[0];
            if now > 5_000_000 && now < 19_800_000 && matches!(kind, SampleKind::Extrapolated | SampleKind::Frozen) {
                missed += 1;
            }
        }
        (missed, back)
    }

    #[test]
    fn the_delay_follows_an_uneven_link() {
        assert!(uneven_link(false).0 > 100, "the fixed delay runs dry on this link");
        let (missed, back) = uneven_link(true);
        assert!(missed < 10, "ran dry {missed} times");
        assert!(back <= 1e-6, "moved back {back} m");
    }

    /// Updates every 33 ms that take 20 ms, and every `every`th comes 250 ms later.
    fn delay_with_a_hitch_every(every: u64) -> u64 {
        let mut link = LinkDelay::default();
        for i in 1..900u64 {
            let late = if i % every == 0 { 250_000 } else { 0 };
            let now = i * 33_000 + 20_000 + late;
            link.arrived((i - 1) * 33_000, now);
            link.follow(now);
        }
        link.delay_us
    }

    #[test]
    fn one_hitch_now_and_then_does_not_make_everything_late() {
        assert_eq!(delay_with_a_hitch_every(1_000), MIN_DELAY_US, "a wait and the margin, less what is gone ahead");
        assert_eq!(delay_with_a_hitch_every(60), MIN_DELAY_US, "one every 2 s");
        assert_eq!(delay_with_a_hitch_every(12), MIN_DELAY_US, "a game that hangs all the time doesn't make everything late");
        assert_eq!(delay_with_a_hitch_every(5), MAX_DELAY_US, "a link that does it all the time is waited for");
    }

    #[test]
    fn a_teleport_is_not_flown() {
        let mut b = InterpBuffer::new();
        b.push(1_000_000, at(0.0, 0.0));
        b.push(1_050_000, at(800.0, 0.0));
        assert_eq!(b.sample(1_149_000).unwrap().0.pos[0], 0.0);
        assert_eq!(b.sample(1_150_000).unwrap().0.pos[0], 800.0);
    }

    /// A car at 20 m/s in a bend of 0.6 rad/s.
    fn in_a_bend(t_us: u64) -> PlayerState {
        let t = t_us as f64 / 1e6;
        let (h, r) = (0.6 * t, 20.0 / 0.6);
        let pos = [r * (h.cos() - 1.0), r * h.sin(), 0.0];
        let vel = [(-h.sin() * 20.0) as f32, (h.cos() * 20.0) as f32, 0.0];
        let mut s = PlayerState { pos, vel, heading: h as f32, ..Default::default() };
        s.set_vehicle(Some(VehicleState { pos, vel, rot: [0.0, 0.0, (h / 2.0).sin() as f32, (h / 2.0).cos() as f32], ..Default::default() }));
        s
    }

    #[test]
    fn a_car_that_is_late_in_a_bend_stays_on_the_road() {
        let mut b = InterpBuffer::new();
        b.push(1_000_000, in_a_bend(1_000_000));
        b.push(1_050_000, in_a_bend(1_050_000));
        b.sample(1_140_000);
        let (s, kind) = b.sample(1_250_000).unwrap(); // 100 ms past the newest
        assert_eq!(kind, SampleKind::Extrapolated);
        let (v, want) = (s.vehicle.unwrap(), in_a_bend(1_150_000));
        assert!((v.pos[0] - want.pos[0]).hypot(v.pos[1] - want.pos[1]) < 0.02, "{:?} {:?}", v.pos, want.pos);
        assert!((yaw_of(v.rot) - want.heading).abs() < 0.001 && (v.angvel[2] - 0.6).abs() < 0.01);
        let later = drawn_later(&s, 16_000);
        let want = in_a_bend(1_166_000);
        assert!((later.pos[0] - want.pos[0]).hypot(later.pos[1] - want.pos[1]) < 0.02);
    }

    /// Each update arrives just after the moment it is for is drawn. The turn was only worked out between two
    /// snapshots, so here it never was, and the car went straight on between updates all through the bend.
    #[test]
    fn a_bend_is_followed_though_every_update_is_a_little_late() {
        let mut b = InterpBuffer::new();
        (b.link.delay_us, b.link.need_us) = (MIN_DELAY_US, MIN_DELAY_US);
        for i in 0..30u64 {
            let t = i * 40_000;
            b.push(t, in_a_bend(t));
            let Some((s, kind)) = b.sample(t + MIN_DELAY_US + 15_000) else { continue };
            assert_eq!(kind, SampleKind::Interpolated, "as meant, not late");
            if i > 1 {
                let (v, want) = (s.vehicle.unwrap(), in_a_bend(t + 15_000));
                assert!((yaw_of(v.rot) - want.heading).abs() < 0.001 && (v.angvel[2] - 0.6).abs() < 0.01, "{i}: {:?}", v.angvel);
            }
        }
    }

    #[test]
    fn a_pause_does_not_raise_the_delay() {
        let mut b = InterpBuffer::new();
        b.push_at(0, at(0.0, 0.0), 10_000);
        b.push_at(5_000_000, at(0.0, 0.0), 5_010_000);
        for i in 0..200u64 {
            b.sample(5_010_000 + i * 16_667);
        }
        assert_eq!(b.link.delay_us, DEFAULT_DELAY_US);
    }

    #[test]
    fn the_floor_is_reached_without_running_backwards() {
        let mut b = InterpBuffer::new();
        b.link.floor_us = 190_000;
        for i in 0..200u64 {
            b.push(i * 16_667, at(i as f64, 0.0));
        }
        let mut last = 0;
        for i in 0..400u64 {
            let now = i * 16_667;
            b.sample(now);
            let t = now.saturating_sub(b.link.delay_us);
            assert!(t >= last);
            last = t;
        }
        assert_eq!(b.link.delay_us, 190_000);
    }

    /// Followed at full speed, what the link asked for, up and down by a few ms, was a jolt each time.
    #[test]
    fn a_small_change_of_the_delay_is_made_gently() {
        let mut link = LinkDelay { need_us: 104_000, ..Default::default() };
        let mut last = (0, link.follow(0));
        for i in 1..1_000u64 {
            if i == 500 {
                link.need_us = 100_000;
            }
            let now = i * 16_667;
            let d = link.follow(now);
            let pace = d.abs_diff(last.1) as f64 / (now - last.0) as f64;
            assert!(pace < 0.011, "{pace} at {i}");
            last = (now, d);
        }
        assert_eq!(last.1, 100_000);
    }

    fn at(x: f64, vx: f32) -> PlayerState {
        PlayerState { pos: [x, 0.0, 0.0], vel: [vx, 0.0, 0.0], ..Default::default() }
    }

    #[test]
    fn interpolates_between_snapshots_100ms_behind() {
        let mut b = InterpBuffer::new();
        b.push(1_000_000, at(0.0, 10.0));
        b.push(1_050_000, at(0.5, 10.0));
        b.push(1_100_000, at(1.0, 10.0));
        let (s, k) = b.sample(1_125_000).unwrap(); // render time 1.025 s
        assert_eq!(k, SampleKind::Interpolated);
        assert!((s.pos[0] - 0.25).abs() < 1e-9);
        let (s, _) = b.sample(1_175_000).unwrap();
        assert!((s.pos[0] - 0.75).abs() < 1e-9);
        assert_eq!(b.len(), 2, "the oldest is dropped once passed");
    }

    #[test]
    fn extrapolates_then_freezes() {
        let mut b = InterpBuffer::new();
        b.push(1_000_000, at(0.0, 10.0));
        let (s, k) = b.sample(1_200_000).unwrap(); // 100 ms past the only snapshot
        assert_eq!(k, SampleKind::Extrapolated);
        assert!((s.pos[0] - 1.0).abs() < 1e-9);
        let (s, k) = b.sample(2_000_000).unwrap();
        assert_eq!(k, SampleKind::Frozen);
        assert!((s.pos[0] - 3.0).abs() < 1e-9, "0.3 s of its way");
        assert_eq!(s.vel, [0.0; 3]);
        let (_, k) = b.sample(900_000).unwrap();
        assert_eq!(k, SampleKind::Oldest);
    }

    #[test]
    fn out_of_order_and_duplicates() {
        let mut b = InterpBuffer::new();
        b.push(1_100_000, at(1.0, 0.0));
        b.push(1_000_000, at(0.0, 0.0));
        b.push(1_050_000, at(0.5, 0.0));
        b.push(1_050_000, at(99.0, 0.0));
        assert_eq!(b.len(), 3);
        let (s, _) = b.sample(1_175_000).unwrap();
        assert!((s.pos[0] - 0.75).abs() < 1e-9);
    }

    #[test]
    fn capacity_keeps_the_newest() {
        let mut b = InterpBuffer::new();
        for i in 0..100u64 {
            b.push(i * 1000, at(i as f64, 0.0));
        }
        assert_eq!(b.len(), CAPACITY);
        b.push(0, at(-1.0, 0.0)); // older than all held: dropped
        assert_eq!(b.newest_time(), Some(99_000));
        assert_eq!(b.len(), CAPACITY);
    }

    #[test]
    fn heading_takes_the_short_way() {
        let a = 3.0f32;
        let b = -3.0f32; // 0.28 rad apart across ±π
        let mid = lerp_angle(a, b, 0.5);
        assert!((mid.abs() - std::f32::consts::PI).abs() < 1e-5, "mid = {mid}");
        assert!((lerp_angle(0.1, 0.3, 0.5) - 0.2).abs() < 1e-6);
    }

    #[test]
    fn distant_respawn_starts_at_the_first_live_snapshot() {
        let mut buffer = InterpBuffer::new();
        let mut corpse = at(0.0, 0.0);
        corpse.set(revived_proto::flags::DEAD, true);
        let respawn = at(1000.0, 0.0);
        buffer.push(1_000_000, corpse);
        buffer.push(1_050_000, respawn);
        let delay = buffer.link.delay_us;
        let (before, _) = buffer.sample(1_025_000 + delay).unwrap();
        assert!(before.has(revived_proto::flags::DEAD));
        assert_eq!(before.pos, corpse.pos);
        let (after, _) = buffer.sample(1_050_000 + delay).unwrap();
        assert!(!after.has(revived_proto::flags::DEAD));
        assert_eq!(after.pos, respawn.pos);
    }

    #[test]
    fn vehicle_rotation_stays_unit_length() {
        let va = VehicleState { rot: [0.0, 0.0, 0.0, 1.0], ..Default::default() };
        let vb = VehicleState { rot: [0.0, 0.0, -std::f32::consts::FRAC_1_SQRT_2, -std::f32::consts::FRAC_1_SQRT_2], ..Default::default() };
        let mut a = PlayerState::default();
        a.set_vehicle(Some(va));
        let mut b2 = PlayerState::default();
        b2.set_vehicle(Some(vb));
        let s = lerp_state(&a, &b2, 0.5);
        let q = s.vehicle.unwrap().rot;
        let n: f32 = q.iter().map(|x| x * x).sum();
        assert!((n - 1.0).abs() < 1e-5);
        assert!(q[3] > 0.0, "took the short way (hemisphere flip)");
    }

    #[test]
    fn aim_blends_the_short_way_only_when_both_have_it() {
        let a = PlayerState { aim: Some([3.0, 0.0]), ..Default::default() };
        let b = PlayerState { aim: Some([-3.0, 0.4]), ..Default::default() };
        let m = lerp_state(&a, &b, 0.5).aim.unwrap();
        assert!((m[0].abs() - std::f32::consts::PI).abs() < 0.01, "through ±π, not 0: {m:?}");
        assert!((m[1] - 0.2).abs() < 1e-6);
        let none = PlayerState::default();
        assert_eq!(lerp_state(&a, &none, 0.5).aim, a.aim, "from the older one");
    }
}
