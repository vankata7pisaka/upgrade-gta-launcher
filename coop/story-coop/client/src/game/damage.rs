//! The state of a car's parts (doors, tyres, windows, health), between the players.
//!
//! A player's own car goes by the player, not by a name of its own. So when they change cars, the other side has to hear
//! of the new one, also that nothing is wrong with it, and must not take what it heard of the old one for the new.

use std::collections::BTreeMap;
use std::time::Duration;

use revived_proto::CarHit;

/// [doors open, doors off, tyres burst, windows gone, body, engine]; the last two 0 to 250.
pub type Parts = [u8; 6];
/// An undamaged car with everything shut.
pub const PRISTINE: Parts = [0, 0, 0, 0, 250, 250];
/// Damage is said again this often: somebody may have joined since.
const AGAIN: Duration = Duration::from_secs(15);

/// Health wobbles by a point or two: less than 8 (of 250) alone is no news.
fn differs(a: Parts, b: Parts) -> bool {
    a[..4] != b[..4] || a[4].abs_diff(b[4]) >= 8 || a[5].abs_diff(b[5]) >= 8
}

/// Whether the parts are to be told. `said`: what was said last under that name, whichever car it was then, and how long
/// ago; nothing said means undamaged.
pub fn to_tell(said: Option<(Parts, Duration)>, parts: Parts) -> bool {
    match said {
        None => differs(parts, PRISTINE),
        Some((last, ago)) => differs(last, parts) || (differs(parts, PRISTINE) && ago >= AGAIN),
    }
}

/// What a car lost between two looks at it, if it is worth telling (doors that merely open are no damage).
pub fn done(before: Parts, now: Parts) -> Option<CarHit> {
    let new = |i: usize| now[i] & !before[i];
    let lost = |i: usize| before[i].saturating_sub(now[i]);
    let hit = CarHit { doors: new(1), tyres: new(2), windows: new(3), body: lost(4), engine: lost(5), ..Default::default() };
    (hit.doors | hit.tyres | hit.windows != 0 || hit.body >= 8 || hit.engine >= 8).then_some(hit)
}

/// A car in state `have` after `hit`. (8 of health is the least that is set: see `VehNatives::apply`.)
pub fn with(have: Parts, hit: &CarHit) -> Parts {
    [have[0], have[1] | hit.doors, have[2] | hit.tyres, have[3] | hit.windows, have[4].saturating_sub(hit.body), have[5].saturating_sub(hit.engine)]
}

/// What was heard of the other players' own cars.
#[derive(Debug, Default)]
pub struct Heard(BTreeMap<u8, (Parts, Option<usize>)>);

impl Heard {
    pub fn hear(&mut self, player: u8, parts: Parts) {
        self.0.insert(player, (parts, None));
    }

    /// What to give `car`, the one `player` is in now or has just got out of. It is about the car they had when it was
    /// heard; in another one, there is nothing to go by until more is heard.
    pub fn for_car(&mut self, player: u8, car: usize) -> Option<Parts> {
        let (parts, about) = self.0.get_mut(&player)?;
        (*about.get_or_insert(car) == car).then_some(*parts)
    }

    pub fn players(&self) -> Vec<u8> {
        self.0.keys().copied().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WRECK: Parts = [1, 2, 4, 8, 60, 90];
    const NOW: Duration = Duration::ZERO;

    /// What the other side shows on a car it has in `car`, after the owner looked at theirs.
    fn look(said: &mut Option<(Parts, Duration)>, heard: &mut Heard, theirs: Parts, car: usize) -> Option<Parts> {
        if to_tell(*said, theirs) {
            *said = Some((theirs, NOW));
            heard.hear(2, theirs);
        }
        heard.for_car(2, car)
    }

    /// From a wreck into a new car: nothing was said of the new one, as nothing was wrong with it, and the other player
    /// saw it lose its doors.
    #[test]
    fn a_new_car_does_not_take_over_the_damage_of_the_old_one() {
        let (mut said, mut heard) = (None, Heard::default());
        assert_eq!(look(&mut said, &mut heard, PRISTINE, 100), None, "nothing to say");
        assert_eq!(look(&mut said, &mut heard, WRECK, 100), Some(WRECK));
        // The copy of the new car is there before the word about it.
        assert_eq!(heard.for_car(2, 200), None);
        assert_eq!(look(&mut said, &mut heard, PRISTINE, 200), Some(PRISTINE));
        assert_eq!(heard.for_car(2, 100), None, "and the wreck isn't mended by it");
        assert_eq!(look(&mut said, &mut heard, WRECK, 200), Some(WRECK));
    }

    /// Shot at by one player, the car its own player sits in ends up the same, whatever state it was in.
    #[test]
    fn what_a_copy_loses_the_real_car_loses() {
        let hit = done([0, 0, 1, 0, 250, 250], [1, 2, 5, 8, 100, 0]).expect("worth telling");
        assert_eq!((hit.doors, hit.tyres, hit.windows, hit.body, hit.engine), (2, 4, 8, 150, 250));
        assert_eq!(with([0, 1, 0, 0, 200, 90], &hit), [0, 3, 4, 8, 50, 0]);
        assert_eq!(done(PRISTINE, [63, 0, 0, 0, 245, 243]), None, "open doors and a scratch");
        assert_eq!(done(WRECK, PRISTINE), None, "repaired");
    }

    #[test]
    fn small_changes_are_not_told_and_damage_is_told_again() {
        assert!(!to_tell(None, [0, 0, 0, 0, 246, 250]));
        assert!(!to_tell(Some((WRECK, NOW)), [1, 2, 4, 8, 63, 90]) && to_tell(Some((WRECK, NOW)), [1, 2, 4, 8, 70, 90]));
        assert!(to_tell(Some((WRECK, AGAIN)), WRECK) && !to_tell(Some((PRISTINE, AGAIN)), PRISTINE));
    }
}
