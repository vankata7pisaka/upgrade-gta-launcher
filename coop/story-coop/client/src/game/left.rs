//! Upgrade GT(a): the cars other players have left behind here.
//!
//! The game never takes one away, as we made it. Every car a player got out of stayed for good, and so did every wreck
//! that was replaced: 27 burning ones in three minutes of two test players driving through houses, and the game went from
//! 30 to 21 fps (24.12.2026). Now they go, one at a time, first those that nobody is near.

use super::*;

const LOOK_EVERY: Duration = Duration::from_secs(2);
/// A wreck burns this long at least, whoever is near.
const BURNS: Duration = Duration::from_secs(20);
const WRECKS: usize = 3;
const WRECK_AWAY_M: f32 = 40.0;
/// Their player's own game keeps the car: when they come back and get in, it is made here again.
const CARS: usize = 8;
const CAR_AWAY_M: f32 = 250.0;
/// One too many goes only from out of sight.
const UNSEEN_M: f32 = 60.0;

#[derive(Default)]
pub(super) struct Left {
    looked: Option<Instant>,
    /// Since when a car has been known as a wreck.
    wrecks: BTreeMap<usize, Instant>,
    pub(super) gone: u64,
}

/// One that was left: since when it is a wreck (if it is one), and how far the nearest player is.
#[derive(Clone, Copy, Debug)]
struct Stands {
    wreck: Option<Duration>,
    away: f32,
}

/// Which of them goes now.
fn goes(cars: &[Stands]) -> Option<usize> {
    let far = |pick: &dyn Fn(&Stands) -> bool| cars.iter().enumerate().filter(|(_, c)| pick(c)).max_by(|a, b| a.1.away.total_cmp(&b.1.away)).map(|(i, _)| i);
    let burnt = |c: &Stands| c.wreck.is_some_and(|t| t >= BURNS);
    let (wrecks, whole) = (cars.iter().filter(|c| c.wreck.is_some()).count(), cars.iter().filter(|c| c.wreck.is_none()).count());
    far(&|c| burnt(c) && (c.away > WRECK_AWAY_M || wrecks > WRECKS))
        .or_else(|| far(&|c| c.wreck.is_none() && (c.away > CAR_AWAY_M || (whole > CARS && c.away > UNSEEN_M))))
}

impl World {
    /// Every tick: takes away what has been left too long, too far off or too often.
    pub(super) fn left_tick(&mut self, local: Option<usize>, peers: &[Peer]) {
        if self.left.looked.is_some_and(|t| t.elapsed() < LOOK_EVERY) || self.parked.is_empty() {
            return;
        }
        self.left.looked = Some(Instant::now());
        // SAFETY: live peds and vehicles, all plain reads.
        let (sat_in, me): (Vec<usize>, Option<Vec3>) = unsafe { (engine::Pool::Peds.live().into_iter().filter_map(|p| engine::ped_vehicle(p)).collect(), local.map(|l| engine::position(l))) };
        let last_mine = self.veh_last_mine.map(|(c, _)| c);
        let mut cars = Vec::new();
        for c in self.parked.iter().filter(|c| c.live() && !c.adopted && Some(c.ptr) != last_mine && !sat_in.contains(&c.ptr)) {
            // SAFETY: a live vehicle.
            let at = unsafe { engine::position(c.ptr) };
            let away = me.into_iter().chain(peers.iter().map(|p| p.at)).map(|p| p.distance(at)).fold(f32::INFINITY, f32::min);
            let wreck = self.copy_is_wreck(c.ptr).then(|| self.left.wrecks.get(&c.ptr).copied().unwrap_or_else(Instant::now));
            cars.push((c.ptr, wreck, away));
        }
        self.left.wrecks = cars.iter().filter_map(|(ptr, wreck, _)| Some((*ptr, (*wreck)?))).collect();
        let stand: Vec<Stands> = cars.iter().map(|(_, wreck, away)| Stands { wreck: wreck.map(|t| t.elapsed()), away: *away }).collect();
        let Some(i) = goes(&stand) else { return };
        let ptr = cars[i].0;
        if let Some(at) = self.parked.iter().position(|c| c.ptr == ptr) {
            crate::core::worldlog::event("left-car", &format!("{:08x} goes: {}{:.0} m away, {} left", self.parked[at].model, if stand[i].wreck.is_some() { "a wreck, " } else { "" }, stand[i].away, cars.len() - 1));
            self.parked.swap_remove(at).remove();
            self.parked_of.retain(|_, p| *p != ptr);
            self.left.wrecks.remove(&ptr);
            self.left.gone += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wreck(s: u64, away: f32) -> Stands {
        Stands { wreck: Some(Duration::from_secs(s)), away }
    }

    fn car(away: f32) -> Stands {
        Stands { wreck: None, away }
    }

    #[test]
    fn wrecks_go_when_nobody_is_near_or_there_are_too_many() {
        assert_eq!(goes(&[wreck(5, 300.0)]), None, "it still burns");
        assert_eq!(goes(&[wreck(30, 20.0), wreck(30, 90.0)]), Some(1), "nobody near");
        assert_eq!(goes(&[wreck(30, 5.0), wreck(30, 9.0), wreck(30, 7.0)]), None, "a few may stay");
        assert_eq!(goes(&[wreck(30, 5.0), wreck(30, 9.0), wreck(30, 7.0), wreck(3, 30.0)]), Some(1), "one too many: the furthest burnt out");
    }

    #[test]
    fn whole_cars_stay_where_somebody_may_come_back_to_them() {
        assert_eq!(goes(&[car(10.0), car(200.0)]), None);
        assert_eq!(goes(&[car(10.0), car(260.0)]), Some(1));
        assert_eq!(goes(&[car(20.0); 12]), None, "in front of us none vanishes");
        let mut nine = vec![car(20.0); 8];
        nine.push(car(80.0));
        assert_eq!(goes(&nine), Some(8), "one too many, out of sight");
        assert_eq!(goes(&[]), None);
    }
}
