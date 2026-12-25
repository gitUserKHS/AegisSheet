//! A cache of what was used lately: painting keeps the texts it laid out and the looks it worked out.

use std::collections::HashMap;
use std::hash::Hash;

/// Two generations of entries. [`Recent::turn`] drops those not used since the turn before, so that
/// scrolling through a large sheet does not collect the whole of it.
pub struct Recent<K, V> {
    now: HashMap<K, V>,
    before: HashMap<K, V>,
}

impl<K, V> Default for Recent<K, V> {
    fn default() -> Self {
        Recent { now: HashMap::new(), before: HashMap::new() }
    }
}

impl<K: Hash + Eq + Copy, V> Recent<K, V> {
    /// The entry of `key` if there is one and it is `right`, else a new one from `make`.
    pub fn get_or(&mut self, key: K, right: impl Fn(&V) -> bool, make: impl FnOnce() -> Option<V>) -> Option<&V> {
        if !self.now.get(&key).is_some_and(&right) {
            let v = match self.before.remove(&key).filter(right) {
                Some(v) => v,
                None => make()?,
            };
            self.now.insert(key, v);
        }
        self.now.get(&key)
    }

    /// Starts a new generation once the present one has more than `most` entries.
    pub fn turn(&mut self, most: usize) {
        if self.now.len() > most {
            self.before = std::mem::take(&mut self.now);
        }
    }

    pub fn clear(&mut self) {
        self.now.clear();
        self.before.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_what_is_used_and_drops_the_rest() {
        let mut r = Recent::default();
        let mut made = 0;
        let mut get = |r: &mut Recent<u32, u32>, k: u32| {
            let v = *r
                .get_or(
                    k,
                    |_| true,
                    || {
                        made += 1;
                        Some(k * 10)
                    },
                )
                .unwrap();
            assert_eq!(v, k * 10);
            made
        };
        assert_eq!((get(&mut r, 1), get(&mut r, 2), get(&mut r, 1)), (1, 2, 2));
        r.turn(2);
        assert_eq!(get(&mut r, 2), 2, "not full yet: nothing goes");
        r.turn(1);
        assert_eq!(get(&mut r, 1), 2, "still there after one turn");
        get(&mut r, 3);
        r.turn(1);
        assert_eq!(get(&mut r, 1), 3, "used in between");
        assert_eq!(get(&mut r, 2), 4, "not used for a whole turn: made again");
        r.clear();
        assert_eq!(get(&mut r, 1), 5);
        // an entry that is not the right one (two texts with one hash) is replaced
        assert_eq!(r.get_or(1, |v| *v == 7, || Some(7)), Some(&7));
        assert_eq!(r.get_or(1, |v| *v == 8, || None), None);
    }
}
