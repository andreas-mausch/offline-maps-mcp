use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

pub struct Cache<K, V> {
    limit: usize,
    state: Mutex<State<K, V>>,
}

struct State<K, V> {
    entries: VecDeque<(K, Arc<V>, usize)>,
    used: usize,
}

impl<K: Eq, V> Cache<K, V> {
    pub fn new(limit: usize) -> Self {
        Self {
            limit,
            state: Mutex::new(State {
                entries: VecDeque::new(),
                used: 0,
            }),
        }
    }

    pub fn get(&self, key: &K) -> Option<Arc<V>> {
        let mut state = self.state.lock().unwrap();
        let index = state.entries.iter().position(|entry| &entry.0 == key)?;
        let entry = state.entries.remove(index).unwrap();
        let value = Arc::clone(&entry.1);
        state.entries.push_back(entry);
        Some(value)
    }

    pub fn insert(&self, key: K, value: Arc<V>, heap_bytes: usize) {
        let weight = heap_bytes.saturating_add(
            size_of::<V>() + size_of::<(K, Arc<V>, usize)>() + 2 * size_of::<usize>(),
        );
        if weight > self.limit {
            return;
        }
        let mut state = self.state.lock().unwrap();
        if let Some(index) = state.entries.iter().position(|entry| entry.0 == key) {
            state.used -= state.entries.remove(index).unwrap().2;
        }
        while state.used > self.limit - weight {
            state.used -= state.entries.pop_front().unwrap().2;
        }
        state.used += weight;
        state.entries.push_back((key, value, weight));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refreshes_hits_and_evicts_by_weight() {
        let cache = Cache::new(350);
        cache.insert(1, Arc::new(()), 100);
        cache.insert(2, Arc::new(()), 100);
        assert!(cache.get(&1).is_some());
        cache.insert(3, Arc::new(()), 100);
        cache.insert(4, Arc::new(()), 350);
        assert!(cache.get(&2).is_none());
        assert!(cache.get(&4).is_none());
        assert!(cache.get(&1).is_some());
        assert!(cache.get(&3).is_some());
    }
}
