//! One lock for each project, file or repository (Issue #9051).
//!
//! One process serves several projects. A lock that all of them share must not
//! be held while a file, Git or GitHub is waited for: one that does not answer
//! would stop every other project.

use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, PoisonError},
};

/// Values that are locked one by one. Only the finding of a value is shared.
pub struct PerKey<K, V> {
    values: Mutex<BTreeMap<K, Arc<Mutex<V>>>>,
    /// At this many, the ones nobody holds are dropped.
    limit: usize,
}

impl<K: Ord + Clone, V: Default> PerKey<K, V> {
    pub const fn new(limit: usize) -> Self {
        Self {
            values: Mutex::new(BTreeMap::new()),
            limit,
        }
    }

    /// The value of `key`, the same one for everybody who holds it.
    pub fn of(&self, key: &K) -> Arc<Mutex<V>> {
        let mut values = self.values.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(value) = values.get(key) {
            return Arc::clone(value);
        }
        if values.len() >= self.limit {
            // Handed out only under this lock, so nobody can take one now.
            values.retain(|_, value| Arc::strong_count(value) > 1);
        }
        Arc::clone(values.entry(key.clone()).or_default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_key_is_locked_and_the_others_are_free() {
        let values = PerKey::<&str, u32>::new(8);
        let one = values.of(&"one");
        let mut held = one.lock().unwrap();
        *held = 7;
        assert!(values.of(&"one").try_lock().is_err());
        assert_eq!(*values.of(&"two").try_lock().unwrap(), 0);
        drop(held);
        assert_eq!(*values.of(&"one").lock().unwrap(), 7);
    }

    #[test]
    fn a_full_map_drops_only_what_nobody_holds() {
        let values = PerKey::<u32, u32>::new(2);
        let held = values.of(&1);
        *held.lock().unwrap() = 1;
        *values.of(&2).lock().unwrap() = 2;
        values.of(&3);
        assert!(Arc::ptr_eq(&held, &values.of(&1)));
        assert_eq!(*values.of(&2).lock().unwrap(), 0, "made anew");
    }
}
