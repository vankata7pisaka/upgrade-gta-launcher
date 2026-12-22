//! Upgrade GT(a): weapons in Story Co-op.
//!
//! - What the mission gives the Story Host, the friend gets too (`Story::Gift`): a weapon that turns up in the host's
//!   inventory while a mission is on, or a good deal more ammo for one.
//! - The friend plays on a copy of the host's save, so theirs were gone at every start. They are kept on their own PC with
//!   their cash (`mine.rs`), and what is missing is given back.

use super::*;
use revived_proto::{coop_role, Story};

const LOOK_EVERY: Duration = Duration::from_millis(1000);
/// In the world this long before anything is read or given (the save's things come in after the spawn).
const SETTLE: Duration = Duration::from_secs(8);
/// After giving back, this long before what they have is written down.
const GIVEN: Duration = Duration::from_secs(6);
/// This much more ammo at once is a pick-up or a gift.
const MORE_AMMO: u32 = 5;
const MOST_AMMO: u32 = 9999;

type Has = BTreeMap<u32, u32>;

#[derive(Default)]
pub(super) struct Guns {
    last: Option<Instant>,
    known: Vec<u32>,
    playing_since: Option<Instant>,
    /// As the host: what they had at the last look, of the mission that is on.
    host_had: Option<Has>,
    /// As the friend: the protagonist whose weapons were given back, and when.
    given_for: Option<(u8, Instant)>,
    pub(super) told: u64,
    pub(super) got: u64,
}

/// What `now` has more than `before`: a new weapon with its ammo, or the ammo that came to one.
fn more(before: &Has, now: &Has) -> Vec<(u32, u32)> {
    now.iter()
        .filter_map(|(w, n)| match before.get(w) {
            None => Some((*w, *n)),
            Some(had) => (*n >= had + MORE_AMMO).then(|| (*w, n - had)),
        })
        .collect()
}

/// The ammo in `ped`'s weapon `hash`, or `None` without that weapon.
unsafe fn ammo_of(ped: usize, inv: usize, hash: u32) -> Option<u32> {
    let item = engine::find_item(inv, hash);
    if item == 0 {
        return None;
    }
    let k0 = engine::rd::<u64>(item + viper_rt::layout::game::inventory::ITEM_KEY);
    let k1 = engine::rd::<u64>(item + viper_rt::layout::game::inventory::ITEM_KEY + 8);
    let key = [(k0 >> 32) as u32, k0 as u32, (k1 >> 32) as u32, k1 as u32];
    let n = cmd::call(&g::GET_AMMO_IN_PED_WEAPON, Args::new().handle(Handle(engine::script_handle(ped))).ptr(key.as_ptr()), 1).i32();
    Some(n.clamp(0, MOST_AMMO as i32) as u32)
}

impl World {
    /// The local player's weapons and their ammo.
    pub(super) fn guns_of(&mut self, local: usize) -> Option<Has> {
        if self.guns.known.is_empty() {
            self.guns.known = engine::weapon_items().into_iter().map(|w| w.hash).filter(|h| *h != UNARMED).collect();
        }
        // SAFETY: the live local ped, its inventory, and items found in it just now.
        unsafe {
            let inv = engine::inventory(local);
            if inv == 0 || self.guns.known.is_empty() {
                return None;
            }
            let all = engine::item_hashes(inv);
            Some(all.into_iter().filter(|h| self.guns.known.contains(h)).filter_map(|h| Some((h, ammo_of(local, inv, h)?))).collect())
        }
    }

    pub(super) fn guns_tick(&mut self, local: usize, role: u8, hosting: bool, in_coop: bool, others: bool) {
        // SAFETY: the live local ped.
        let well = unsafe { engine::health_and_max(local).0 > 0.0 };
        if !INTERACTIVE.load(Relaxed) || IN_MENU.load(Relaxed) || !well {
            return; // in a cutscene the weapons can be gone for a moment
        }
        let since = *self.guns.playing_since.get_or_insert_with(Instant::now);
        if since.elapsed() < SETTLE || self.guns.last.is_some_and(|t| t.elapsed() < LOOK_EVERY) {
            return;
        }
        self.guns.last = Some(Instant::now());
        if !in_coop {
            (self.guns.host_had, self.guns.given_for) = (None, None);
        } else if hosting {
            self.guns.given_for = None;
            self.guns_tell(local, others);
        } else {
            self.guns.host_had = None;
            self.guns_keep(local, role);
        }
    }

    fn guns_tell(&mut self, local: usize, others: bool) {
        if !self.scripts.own_mission() {
            self.guns.host_had = None;
            return;
        }
        let Some(now) = self.guns_of(local) else { return };
        // (At the first look of a mission: what they have is theirs.)
        if let Some(before) = self.guns.host_had.replace(now.clone()).filter(|_| others) {
            for (weapon, ammo) in more(&before, &now) {
                crate::core::worldlog::event("gift", &format!("told {weapon:08x} ammo {ammo}"));
                self.guns.told += 1;
                crate::game::story_out(Story::Gift { weapon, ammo: ammo.min(MOST_AMMO) as u16 });
            }
        }
    }

    /// The host's mission gave them a weapon: so it does us.
    pub(super) fn gift_heard(&mut self, local: usize, weapon: u32, ammo: u16) {
        // SAFETY: the live local ped's inventory; a weapon this game knows.
        let given = unsafe {
            let inv = engine::inventory(local);
            inv != 0 && engine::weapon_exists(weapon) && engine::add_weapon_item(inv, weapon, u32::from(ammo))
        };
        crate::core::worldlog::event("gift", &format!("got {weapon:08x} ammo {ammo} given={given}"));
        if given {
            self.guns.got += 1;
            announce(std::iter::once("The mission gave you both a weapon or ammo".into()));
        }
    }

    fn guns_keep(&mut self, local: usize, role: u8) {
        if role == coop_role::NONE {
            return;
        }
        let Some(have) = self.guns_of(local) else { return };
        match self.guns.given_for {
            Some((r, at)) if r == role => {
                if at.elapsed() >= GIVEN && self.mine.book().guns.get(&role) != Some(&have) {
                    self.mine.book().guns.insert(role, have);
                    self.mine.write();
                }
            }
            _ => {
                self.guns.given_for = Some((role, Instant::now()));
                let Some(want) = self.mine.book().guns.get(&role).cloned() else { return };
                let missing = more(&have, &want);
                // SAFETY: as in `gift_heard`.
                let n = unsafe {
                    let inv = engine::inventory(local);
                    missing.iter().filter(|(w, ammo)| engine::weapon_exists(*w) && engine::add_weapon_item(inv, *w, *ammo)).count()
                };
                crate::core::worldlog::event("gift", &format!("own weapons back: {n} of {} missing", missing.len()));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_weapon_or_much_more_ammo_is_a_gift() {
        let had = Has::from([(1, 30), (2, 0)]);
        assert!(more(&had, &had).is_empty());
        assert!(more(&had, &Has::from([(1, 12)])).is_empty(), "shots and a weapon taken away are none");
        assert_eq!(more(&had, &Has::from([(1, 60), (2, 2), (3, 90)])), [(1, 30), (3, 90)]);
    }
}
