//! The icon cache: answers by (icon name, pixel size), the least recently
//! used one evicted first, bounded by entry count and by bytes at once.
//!
//! **Why both bounds.** The byte bound is the memory promise (a bitmap is
//! `size * size * 4` bytes, so a few large ones weigh as much as many
//! small ones); the entry bound keeps the many tiny entries (a `Missing`
//! answer weighs only its name) from piling up under it. Each entry's
//! weight counts its name too, so a long `Icon=` path pays for itself.
//!
//! **Order** is a counter, not a clock: every hit and every insert takes
//! the next tick, and `order` maps ticks to keys, so the oldest is the
//! first key and a touch is two `log n` operations.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use crate::catalog::appstream::CachedIcons;

/// What a cached icon's width, height and scale weigh, next to its name.
const SIZE_BYTES: usize = 3 * std::mem::size_of::<u32>();

/// What an answer is cached under: the `Icon=` value (empty when there is
/// none), the catalog's cached icons, and the bitmap's side in pixels.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Key {
    pub name: String,
    pub cached: Option<Arc<CachedIcons>>,
    pub size: u32,
}

impl Key {
    #[cfg(test)]
    pub fn new(name: &str, size: u32) -> Self {
        Self::with_cached(name, None, size)
    }

    pub fn with_cached(name: &str, cached: Option<Arc<CachedIcons>>, size: u32) -> Self {
        Self {
            name: name.to_string(),
            cached,
            size,
        }
    }

    /// What the key itself weighs in the cache: its name, and its cached
    /// icons' names (each answer that names them keeps them alive).
    pub fn weight(&self) -> usize {
        let cached = self.cached.as_ref().map_or(0, |cached| {
            cached.origin.as_str().len()
                + cached
                    .icons
                    .iter()
                    .map(|icon| icon.name.as_str().len() + SIZE_BYTES)
                    .sum::<usize>()
        });
        self.name.len() + cached
    }
}

struct Slot<V> {
    value: V,
    weight: usize,
    tick: u64,
}

/// The cache. Not shared: the service keeps it behind its one lock.
pub struct Lru<V> {
    slots: HashMap<Key, Slot<V>>,
    order: BTreeMap<u64, Key>,
    next_tick: u64,
    bytes: usize,
    max_entries: usize,
    max_bytes: usize,
}

impl<V> Lru<V> {
    pub fn new(max_entries: usize, max_bytes: usize) -> Self {
        Self {
            slots: HashMap::new(),
            order: BTreeMap::new(),
            next_tick: 0,
            bytes: 0,
            max_entries,
            max_bytes,
        }
    }

    fn tick(&mut self) -> u64 {
        let tick = self.next_tick;
        self.next_tick += 1;
        tick
    }

    /// The cached value, now the most recently used.
    pub fn get(&mut self, key: &Key) -> Option<&V> {
        let tick = self.tick();
        let slot = self.slots.get_mut(key)?;
        self.order.remove(&slot.tick);
        slot.tick = tick;
        self.order.insert(tick, key.clone());
        Some(&slot.value)
    }

    /// The cached value, without touching its order.
    pub fn peek(&self, key: &Key) -> Option<&V> {
        self.slots.get(key).map(|slot| &slot.value)
    }

    /// Whether `weight` could be cached at all: more than the whole byte
    /// bound never is.
    pub fn fits(&self, weight: usize) -> bool {
        weight <= self.max_bytes
    }

    /// Caches `value` (replacing the key's old one) as the most recently
    /// used, then evicts the least recently used until both bounds hold.
    /// `false`, and nothing cached, when `weight` alone is over the byte
    /// bound.
    pub fn insert(&mut self, key: Key, value: V, weight: usize) -> bool {
        if !self.fits(weight) {
            return false;
        }
        self.remove(&key);
        let tick = self.tick();
        self.order.insert(tick, key.clone());
        self.bytes += weight;
        self.slots.insert(
            key,
            Slot {
                value,
                weight,
                tick,
            },
        );
        while self.slots.len() > self.max_entries || self.bytes > self.max_bytes {
            let Some((_, oldest)) = self.order.pop_first() else {
                break;
            };
            if let Some(slot) = self.slots.remove(&oldest) {
                self.bytes -= slot.weight;
            }
        }
        true
    }

    fn remove(&mut self, key: &Key) {
        if let Some(slot) = self.slots.remove(key) {
            self.order.remove(&slot.tick);
            self.bytes -= slot.weight;
        }
    }

    pub fn clear(&mut self) {
        self.slots.clear();
        self.order.clear();
        self.bytes = 0;
    }

    #[cfg_attr(not(test), expect(dead_code))] // read by the tests and by Advanced, later
    pub fn len(&self) -> usize {
        self.slots.len()
    }

    /// The summed weight of what is cached.
    #[cfg_attr(not(test), expect(dead_code))] // read by the tests and by Advanced, later
    pub fn bytes(&self) -> usize {
        self.bytes
    }

    /// Whether `key` is cached, without touching its order.
    #[cfg_attr(not(test), expect(dead_code))] // read by the tests and by Advanced, later
    pub fn contains(&self, key: &Key) -> bool {
        self.slots.contains_key(key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(name: &str) -> Key {
        Key::new(name, 48)
    }

    #[test]
    fn the_entry_bound_evicts_the_least_recently_used() {
        let mut cache = Lru::new(3, usize::MAX);
        for name in ["a", "b", "c"] {
            assert!(cache.insert(key(name), name, 1));
        }
        // `a` is read: `b` is now the oldest.
        assert_eq!(cache.get(&key("a")), Some(&"a"));
        cache.insert(key("d"), "d", 1);
        assert_eq!(cache.len(), 3);
        assert!(!cache.contains(&key("b")), "the least recently used goes");
        for name in ["a", "c", "d"] {
            assert!(cache.contains(&key(name)), "{name} stays");
        }
    }

    #[test]
    fn the_byte_bound_evicts_until_it_holds() {
        let mut cache = Lru::new(100, 10);
        cache.insert(key("a"), (), 4);
        cache.insert(key("b"), (), 4);
        assert_eq!(cache.bytes(), 8);
        // 8 + 5 > 10: evicting `a`, the oldest, leaves 9.
        cache.insert(key("c"), (), 5);
        assert_eq!(cache.bytes(), 9);
        assert!(!cache.contains(&key("a")) && cache.contains(&key("b")));
        // A heavy one evicts several.
        cache.insert(key("d"), (), 9);
        assert_eq!((cache.len(), cache.bytes()), (1, 9));
        assert!(cache.contains(&key("d")));
    }

    #[test]
    fn peeking_does_not_touch_the_order() {
        let mut cache = Lru::new(2, usize::MAX);
        cache.insert(key("a"), "a", 1);
        cache.insert(key("b"), "b", 1);
        assert_eq!(cache.peek(&key("a")), Some(&"a"));
        assert_eq!(cache.peek(&key("none")), None);
        // `a` is still the oldest: a peek is no use.
        cache.insert(key("c"), "c", 1);
        assert!(!cache.contains(&key("a")) && cache.contains(&key("b")));
    }

    #[test]
    fn an_entry_over_the_whole_byte_bound_is_refused() {
        let mut cache = Lru::new(100, 10);
        cache.insert(key("a"), (), 4);
        assert!(!cache.insert(key("big"), (), 11));
        assert!(cache.contains(&key("a")), "nothing was evicted for it");
        assert_eq!(cache.bytes(), 4);
    }

    #[test]
    fn replacing_a_key_replaces_its_weight() {
        let mut cache = Lru::new(100, 100);
        cache.insert(key("a"), 1, 40);
        cache.insert(key("a"), 2, 10);
        assert_eq!((cache.len(), cache.bytes()), (1, 10));
        assert_eq!(cache.get(&key("a")), Some(&2));
    }

    #[test]
    fn a_name_and_a_size_make_two_keys() {
        let mut cache = Lru::new(10, 100);
        cache.insert(Key::new("a", 48), 48, 1);
        cache.insert(Key::new("a", 96), 96, 1);
        assert_eq!(cache.get(&Key::new("a", 96)), Some(&96));
        assert_eq!(cache.get(&Key::new("a", 48)), Some(&48));
    }

    #[test]
    fn the_cached_icons_are_part_of_the_key_and_weigh_their_names() {
        use crate::catalog::appstream::{CachedIcon, IconName, IconTree, OriginName};
        let cached = Arc::new(CachedIcons {
            tree: IconTree::System,
            origin: OriginName::new("origin").unwrap(),
            icons: vec![CachedIcon {
                name: IconName::new("app.jxl").unwrap(),
                width: 64,
                height: 64,
                scale: 1,
            }],
        });
        let with = Key::with_cached("app", Some(Arc::clone(&cached)), 96);
        let mut cache = Lru::new(10, 100);
        cache.insert(Key::new("app", 96), "theme only", 1);
        cache.insert(with.clone(), "with the catalog", 1);
        assert_eq!(cache.get(&Key::new("app", 96)), Some(&"theme only"));
        assert_eq!(cache.get(&with), Some(&"with the catalog"));
        assert_eq!(Key::new("app", 96).weight(), 3);
        assert_eq!(
            with.weight(),
            3 + "origin".len() + "app.jxl".len() + SIZE_BYTES
        );
    }

    #[test]
    fn clear_forgets_everything() {
        let mut cache = Lru::new(10, 100);
        cache.insert(key("a"), (), 5);
        cache.clear();
        assert_eq!((cache.len(), cache.bytes()), (0, 0));
        assert!(cache.get(&key("a")).is_none());
        cache.insert(key("a"), (), 5);
        assert_eq!(cache.len(), 1);
    }
}
