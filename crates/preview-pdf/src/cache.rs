//! Bounded LRU cache enforcing both entry-count and byte-budget caps so off-screen
//! PDF page textures are evicted before RSS grows unbounded.

use std::collections::{HashMap, VecDeque};
use std::hash::Hash;

/// Cache key uniquely identifying a rendered PDF page variant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PageKey {
    pub page_index: usize,
    /// Zoom scale quantized to thousandths (e.g., 1500 = 1.5x) to avoid float hash drift.
    pub scale_milli: u32,
    pub dark_mode: bool,
}

impl PageKey {
    pub fn new(page_index: usize, scale: f64, dark_mode: bool) -> Self {
        let scale_milli = (scale.clamp(0.1, 16.0) * 1000.0).round() as u32;
        Self {
            page_index,
            scale_milli,
            dark_mode,
        }
    }
}

struct Entry<V> {
    value: V,
    bytes: usize,
}

/// Byte- and count-bounded LRU cache.
pub struct PageCache<K, V> {
    max_entries: usize,
    max_bytes: usize,
    current_bytes: usize,
    map: HashMap<K, Entry<V>>,
    order: VecDeque<K>,
}

impl<K: Eq + Hash + Copy, V: Clone> PageCache<K, V> {
    pub fn new(max_entries: usize, max_bytes: usize) -> Self {
        Self {
            max_entries: max_entries.max(1),
            max_bytes: max_bytes.max(1),
            current_bytes: 0,
            map: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    pub fn bytes_used(&self) -> usize {
        self.current_bytes
    }

    /// Look up `key` and promote it to most-recently-used.
    pub fn get(&mut self, key: &K) -> Option<V> {
        let val = self.map.get(key)?.value.clone();
        self.touch(*key);
        Some(val)
    }

    /// Insert `key` with its estimated memory footprint, evicting least-recently-used
    /// entries until both `max_entries` and `max_bytes` are satisfied.
    pub fn insert(&mut self, key: K, value: V, bytes: usize) {
        if let Some(prev) = self.map.remove(&key) {
            self.current_bytes = self.current_bytes.saturating_sub(prev.bytes);
            self.remove_from_order(&key);
        }

        // Evict LRU entries until adding `bytes` fits within limits (unless a single
        // zoomed page exceeds `max_bytes`, in which case we still cache that one page).
        while !self.order.is_empty()
            && (self.map.len() >= self.max_entries
                || self.current_bytes.saturating_add(bytes) > self.max_bytes)
        {
            if let Some(oldest) = self.order.pop_front() {
                if let Some(evicted) = self.map.remove(&oldest) {
                    self.current_bytes = self.current_bytes.saturating_sub(evicted.bytes);
                }
            }
        }

        self.current_bytes = self.current_bytes.saturating_add(bytes);
        self.map.insert(key, Entry { value, bytes });
        self.order.push_back(key);
    }

    /// Drop all cached entries (e.g., on zoom reset or document close).
    pub fn clear(&mut self) {
        self.map.clear();
        self.order.clear();
        self.current_bytes = 0;
    }

    fn touch(&mut self, key: K) {
        self.remove_from_order(&key);
        self.order.push_back(key);
    }

    fn remove_from_order(&mut self, key: &K) {
        if let Some(pos) = self.order.iter().position(|k| k == key) {
            self.order.remove(pos);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evicts_lru_by_count_and_byte_budget() {
        let mut cache = PageCache::new(3, 100);
        let k0 = PageKey::new(0, 1.0, false);
        let k1 = PageKey::new(1, 1.0, false);
        let k2 = PageKey::new(2, 1.0, false);
        let k3 = PageKey::new(3, 1.0, false);

        cache.insert(k0, "p0", 40);
        cache.insert(k1, "p1", 40);
        // Touch k0 so k1 becomes LRU.
        assert_eq!(cache.get(&k0), Some("p0"));

        // Inserting k2 (40 bytes) exceeds 100-byte budget -> evicts k1 (LRU).
        cache.insert(k2, "p2", 40);
        assert_eq!(cache.get(&k1), None);
        assert_eq!(cache.get(&k0), Some("p0"));
        assert_eq!(cache.bytes_used(), 80);

        // Inserting k3 (30 bytes) exceeds 100 bytes -> evicts k2 (now LRU since k0 was touched).
        cache.insert(k3, "p3", 30);
        assert_eq!(cache.get(&k2), None);
        assert_eq!(cache.get(&k0), Some("p0"));
        assert_eq!(cache.get(&k3), Some("p3"));
        assert_eq!(cache.bytes_used(), 70);
    }
}
