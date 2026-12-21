//! Shots and hits (B98, for A78/A79). v1 is shooter-authoritative (the tester's call): the shooter's
//! client decides a hit, the server only applies sanity caps and routes it.
//!
//! - `Shot`: relayed, with the shooter's id, to every other player within [`SHOT_RANGE_M`] of the
//!   shot's origin (a player with no state yet gets it too). Dropped if it comes faster than
//!   [`SHOT_RATE`] (burst [`SHOT_BURST`]), has a non-finite field, or starts more than
//!   [`SHOT_ORIGIN_SLACK_M`] from the shooter's last known position.
//! - `Hit`: delivered, with the shooter's id, to `target` only. Dropped if the target isn't on, is the
//!   shooter, is farther than [`HIT_RANGE_M`] from the shooter (when both positions are known), or
//!   hits come faster than [`HIT_RATE`] (burst [`HIT_BURST`]). Damage above [`DAMAGE_CAP`] is cut to it.

/// Shots per second a player may fire on average (fast automatic weapons ~15/s).
pub const SHOT_RATE: f64 = 20.0;
pub const SHOT_BURST: f64 = 30.0;
/// Hits per second a player may report on average (a shotgun blast hits once per target).
pub const HIT_RATE: f64 = 20.0;
pub const HIT_BURST: f64 = 30.0;
/// Players farther than this from a shot's origin don't get it (sound and tracers fade well before).
pub const SHOT_RANGE_M: f64 = 400.0;
/// A shot may start this far from the shooter's last reported position (states are 50 ms apart,
/// vehicles move fast, muzzles are off-centre).
pub const SHOT_ORIGIN_SLACK_M: f64 = 50.0;
/// A hit at more than this distance between shooter and target is refused (sniper range).
pub const HIT_RANGE_M: f64 = 1000.0;
/// Most damage one hit may do; more is cut to this (a full health bar is 200).
pub const DAMAGE_CAP: u16 = 250;

/// B121: AmbientCombat events per second a host may send on average. A116's client sends one per armed ped
/// on change (at most every 120 ms) and every 3 s while armed: a 20-ped police shootout changing all the time
/// is ~160/s for a moment, ~7/s once it settles. Past the burst the server drops the rest, and the 3 s
/// resend repairs an armed ped; a dropped "weapon 0" is only repaired if the client resends it.
/// At 40/s, all that eight events per round trip left room for, a long shootout lost over half of it.
pub const AMBIENT_COMBAT_RATE: f64 = 120.0;
pub const AMBIENT_COMBAT_BURST: f64 = 240.0;
/// B121: Wanted events per second a player may send on average (on change and every 10 s while above 0).
pub const WANTED_RATE: f64 = 2.0;
pub const WANTED_BURST: f64 = 6.0;
/// A123: world object states a player may report (a smash-and-grab breaks and empties a few cases a second).
pub const OBJECT_RATE: f64 = 20.0;
pub const OBJECT_BURST: f64 = 80.0;
/// Story Co-op: doors and car radio a player may report (a door a few times while it swings).
pub const STORY_RATE: f64 = 20.0;
pub const STORY_BURST: f64 = 60.0;

/// Token bucket: `rate` per second, at most `burst` stored.
#[derive(Clone, Debug)]
pub struct Bucket {
    tokens: f64,
    last_us: Option<u64>,
}

impl Bucket {
    pub fn new(burst: f64) -> Self {
        Self { tokens: burst, last_us: None }
    }

    /// Takes one token if there is one.
    pub fn take(&mut self, now_us: u64, rate: f64, burst: f64) -> bool {
        if let Some(t) = self.last_us {
            self.tokens = (self.tokens + now_us.saturating_sub(t) as f64 / 1e6 * rate).min(burst);
        }
        self.last_us = Some(now_us);
        if self.tokens >= 1.0 {
            self.tokens -= 1.0;
            true
        } else {
            false
        }
    }
}

/// What the server did with shots and hits, for the log and tests.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CombatStats {
    pub shots_relayed: u64,
    pub shots_dropped: u64,
    pub hits_delivered: u64,
    pub hits_dropped: u64,
    pub damage_capped: u64,
    /// B121: AmbientCombat (not from a host, or over the rate) and Wanted (over the rate) dropped.
    pub ambient_combat_dropped: u64,
    pub wanted_dropped: u64,
}

pub fn dist(a: [f64; 3], b: [f64; 3]) -> f64 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

/// A shot's numbers are usable (no NaN/inf, direction not zero).
pub fn shot_ok(origin: [f64; 3], dir: [f32; 3]) -> bool {
    origin.iter().all(|v| v.is_finite())
        && dir.iter().all(|v| v.is_finite())
        && dir.iter().map(|v| v * v).sum::<f32>() > 1e-6
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bucket_allows_burst_then_rate() {
        let mut b = Bucket::new(3.0);
        assert!((0..3).all(|_| b.take(0, 10.0, 3.0)));
        assert!(!b.take(0, 10.0, 3.0));
        assert!(b.take(100_000, 10.0, 3.0)); // 0.1 s at 10/s = 1 token
        assert!(!b.take(100_000, 10.0, 3.0));
        assert!((0..3).all(|_| b.take(10_000_000, 10.0, 3.0)), "refills to the burst, no more");
        assert!(!b.take(10_000_000, 10.0, 3.0));
    }

    #[test]
    fn bad_shots() {
        assert!(shot_ok([1.0, 2.0, 3.0], [0.0, 1.0, 0.0]));
        assert!(!shot_ok([f64::NAN, 2.0, 3.0], [0.0, 1.0, 0.0]));
        assert!(!shot_ok([1.0, 2.0, 3.0], [0.0, f32::INFINITY, 0.0]));
        assert!(!shot_ok([1.0, 2.0, 3.0], [0.0, 0.0, 0.0]));
    }
}
