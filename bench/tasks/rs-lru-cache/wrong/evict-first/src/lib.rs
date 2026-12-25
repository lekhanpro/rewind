use std::collections::{BTreeMap, HashMap};
use std::hash::Hash;

pub struct Lru<K, V> {
    capacity: usize,
    /// Each value with the time it was last used.
    values: HashMap<K, (V, u64)>,
    /// The same keys by that time, so oldest first.
    order: BTreeMap<u64, K>,
    clock: u64,
}

impl<K: Hash + Eq + Clone, V> Lru<K, V> {
    pub fn new(capacity: usize) -> Self {
        Self { capacity, values: HashMap::new(), order: BTreeMap::new(), clock: 0 }
    }

    pub fn len(&self) -> usize {
        self.values.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn get(&mut self, key: &K) -> Option<&V> {
        let (value, used) = self.values.get_mut(key)?;
        self.clock += 1;
        let key = self.order.remove(used)?;
        self.order.insert(self.clock, key);
        *used = self.clock;
        Some(value)
    }

    pub fn peek(&self, key: &K) -> Option<&V> {
        self.values.get(key).map(|(v, _)| v)
    }

    pub fn put(&mut self, key: K, value: V) -> Option<(K, V)> {
        if self.capacity == 0 {
            return Some((key, value));
        }
        let mut out = None;
        if self.len() >= self.capacity {
            out = self.order.pop_first().and_then(|(_, k)| self.values.remove(&k).map(|(v, _)| (k, v)));
        }
        if let Some(old) = self.remove(&key) {
            out = Some((key.clone(), old));
        }
        self.clock += 1;
        self.order.insert(self.clock, key.clone());
        self.values.insert(key, (value, self.clock));
        out
    }

    pub fn remove(&mut self, key: &K) -> Option<V> {
        let (value, used) = self.values.remove(key)?;
        self.order.remove(&used);
        Some(value)
    }

    pub fn iter(&self) -> impl Iterator<Item = (&K, &V)> {
        self.order.values().rev().filter_map(|k| Some((k, self.peek(k)?)))
    }
}
