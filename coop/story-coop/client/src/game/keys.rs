//! The names under which the host reports its cars and people.
//!
//! They used to be the low 16 bits of the game's own entity id, which the game gives to the next car as soon as one
//! is gone: on the other PC the old car's copy then became the new car and shot across the street to it. A key from
//! here is not given to anything else until 65 thousand others have been, hours later.

use std::collections::HashMap;

#[derive(Debug, Default)]
pub struct Keys {
    /// Entity -> (its pool slot with generation, its key).
    of: HashMap<usize, (u32, u16)>,
    /// Key -> entity.
    by_key: HashMap<u16, usize>,
    last: u16,
}

impl Keys {
    /// The key of the entity at `ptr` whose pool slot is `slot`. Another slot (or generation) at the same address is
    /// another entity. Never 0, which stands for a player's own car elsewhere.
    pub fn of(&mut self, ptr: usize, slot: u32) -> u16 {
        if let Some((s, key)) = self.of.get(&ptr).copied() {
            if s == slot {
                return key;
            }
            self.by_key.remove(&key);
        }
        loop {
            self.last = self.last.wrapping_add(1);
            if self.last != 0 && !self.by_key.contains_key(&self.last) {
                break;
            }
        }
        self.of.insert(ptr, (slot, self.last));
        self.by_key.insert(self.last, ptr);
        self.last
    }

    /// The entity with this key and the slot it had.
    pub fn find(&self, key: u16) -> Option<(usize, u32)> {
        let ptr = *self.by_key.get(&key)?;
        self.of.get(&ptr).map(|(slot, _)| (ptr, *slot))
    }

    pub fn len(&self) -> usize {
        self.of.len()
    }

    pub fn is_empty(&self) -> bool {
        self.of.is_empty()
    }

    /// Forgets entities that are gone. `slot_now`: what is at an address now.
    pub fn tidy(&mut self, slot_now: impl Fn(usize) -> Option<u32>) {
        let by_key = &mut self.by_key;
        self.of.retain(|ptr, (slot, key)| {
            let here = slot_now(*ptr) == Some(*slot);
            if !here {
                by_key.remove(key);
            }
            here
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_car_at_the_old_address_has_a_new_name() {
        let mut k = Keys::default();
        let a = k.of(0x1000, 1);
        assert_eq!(k.of(0x1000, 1), a, "the same one keeps it");
        let b = k.of(0x1000, 0x101);
        assert_ne!(a, b);
        assert_eq!(k.find(a), None);
        assert_eq!(k.find(b), Some((0x1000, 0x101)));
    }

    #[test]
    fn keys_are_never_zero_and_never_shared_even_after_wrapping() {
        let mut k = Keys::default();
        let kept = k.of(1, 1);
        let mut live = std::collections::HashSet::from([kept]);
        for i in 0..200_000usize {
            let key = k.of(2 + i % 50, i as u32);
            assert_ne!(key, 0);
            assert_ne!(key, kept);
            live.insert(key);
        }
        assert_eq!(k.len(), 51);
        assert!(live.len() > 60_000, "reused early: {}", live.len());
    }

    #[test]
    fn what_is_gone_is_forgotten() {
        let mut k = Keys::default();
        let (a, b) = (k.of(1, 1), k.of(2, 1));
        k.tidy(|p| (p == 2).then_some(1));
        assert_eq!((k.find(a), k.find(b)), (None, Some((2, 1))));
    }
}
