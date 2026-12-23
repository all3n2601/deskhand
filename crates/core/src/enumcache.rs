//! A short-lived cache for "list the children (or the windows) of this element" answers (R5.5, audit F24).
//!
//! A backend turns each change event into an element id by finding the element again in the tree: on every
//! event it listed an app's windows, or the children at each level on the way up, from scratch. A person typing
//! raises an event per key, so one burst repeated the same enumeration dozens of times. This keeps the last answer
//! for a very short time and says so in two counters, so a regression shows in `metrics`.
//!
//! What it never does, because an id that names the wrong element is worse than an event that is dropped:
//! - It never outlives `ttl` (a burst is milliseconds long; callers use 100 ms to 250 ms).
//! - Callers drop it on any event that can change the shape of the tree (a window opened or closed, an element
//!   destroyed, focus moved: the windows can be reordered) and use the fresh answer from then on.
//! - A lookup that fails against a cached answer is repeated once against a fresh one (`locate`), so a cached
//!   list can only ever *add* a lookup, never turn a found element into a missing one.
//!
//! No clock and no OS calls here: the time is a parameter, so the tests are deterministic.
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The most entries a cache keeps; the oldest goes first. An event burst touches a handful of parents.
pub const MAX_ENTRIES: usize = 32;

/// How many answers came from the cache and how many had to be asked for again.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CacheStats {
    pub hits: u64,
    pub misses: u64,
}

/// The counters one or more caches count into (shared with the backend, which reports them in `metrics`).
#[derive(Debug, Default)]
pub struct CacheCounters {
    hits: AtomicU64,
    misses: AtomicU64,
}

impl CacheCounters {
    pub fn new() -> Arc<Self> { Arc::new(Self::default()) }
    pub fn hit(&self) { self.hits.fetch_add(1, Ordering::Relaxed); }
    pub fn miss(&self) { self.misses.fetch_add(1, Ordering::Relaxed); }
    pub fn stats(&self) -> CacheStats { CacheStats { hits: self.hits.load(Ordering::Relaxed), misses: self.misses.load(Ordering::Relaxed) } }
}

/// Answers by key, each good for `ttl`. Keys are compared with `==` (an element handle has no hash), so the list is
/// kept short.
pub struct EnumCache<K, V> {
    ttl: Duration,
    entries: Vec<(K, Instant, V)>,
    counters: Arc<CacheCounters>,
}

impl<K: PartialEq + Clone, V: Clone> EnumCache<K, V> {
    pub fn new(ttl: Duration, counters: Arc<CacheCounters>) -> Self { Self { ttl, entries: Vec::new(), counters } }

    /// The cached answer for `key` if it is younger than `ttl` at `now`; else `fetch()`, which is then kept.
    pub fn get_or_fetch(&mut self, key: &K, now: Instant, fetch: impl FnOnce() -> V) -> V { self.get_or_fetch_from(key, now, fetch).0 }

    /// `get_or_fetch`, also saying whether the answer came from the cache (a caller that does not find what it looks for in a
    /// cached answer asks again with `refresh`).
    pub fn get_or_fetch_from(&mut self, key: &K, now: Instant, fetch: impl FnOnce() -> V) -> (V, bool) {
        if let Some((_, at, v)) = self.entries.iter().find(|(k, _, _)| k == key) {
            if now.saturating_duration_since(*at) < self.ttl {
                self.counters.hit();
                return (v.clone(), true);
            }
        }
        (self.refresh(key, now, fetch), false)
    }

    /// Ask again whatever is cached, and keep the answer.
    pub fn refresh(&mut self, key: &K, now: Instant, fetch: impl FnOnce() -> V) -> V {
        self.counters.miss();
        let v = fetch();
        self.entries.retain(|(k, _, _)| k != key);
        if self.entries.len() >= MAX_ENTRIES {
            self.entries.remove(0);
        }
        self.entries.push((key.clone(), now, v.clone()));
        v
    }

    /// Forget everything (the shape of the tree may have changed).
    pub fn clear(&mut self) { self.entries.clear(); }

    pub fn len(&self) -> usize { self.entries.len() }
    pub fn is_empty(&self) -> bool { self.entries.is_empty() }
}

/// The index path of `el` below the root the way a read numbers it (`0.2.1` is `[0, 2, 1]`), found by walking up:
/// `parent` gives an element's parent, `is_root` says the walk is done, and `children(parent, fresh)` lists a
/// parent's children, from the cache unless `fresh`. An element missing from a *cached* list is looked for in a
/// fresh one before the walk gives up, so a cache can only save calls, never lose an element. `None` when it cannot
/// be placed within `max_depth` levels.
pub fn locate<E: Clone + PartialEq>(
    el: &E,
    parent: impl Fn(&E) -> Option<E>,
    is_root: impl Fn(&E) -> bool,
    children: &mut dyn FnMut(&E, bool) -> Vec<E>,
    max_depth: usize,
) -> Option<Vec<usize>> {
    let mut idx = vec![];
    let mut cur = el.clone();
    for _ in 0..=max_depth {
        let p = parent(&cur)?;
        let i = match children(&p, false).iter().position(|c| *c == cur) {
            Some(i) => i,
            None => children(&p, true).iter().position(|c| *c == cur)?,
        };
        idx.push(i);
        let at_root = is_root(&p);
        cur = p;
        if at_root {
            idx.reverse();
            return Some(idx);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    const TTL: Duration = Duration::from_millis(100);

    fn cache() -> (EnumCache<String, Vec<u32>>, Arc<CacheCounters>) {
        let c = CacheCounters::new();
        (EnumCache::new(TTL, Arc::clone(&c)), c)
    }

    #[test]
    fn a_burst_inside_the_ttl_asks_once_and_counts_the_rest_as_hits() {
        let (mut cache, counters) = cache();
        let t0 = Instant::now();
        let asked = Cell::new(0);
        for i in 0..50u64 {
            let v = cache.get_or_fetch(&"app".to_string(), t0 + Duration::from_millis(i), || { asked.set(asked.get() + 1); vec![1, 2, 3] });
            assert_eq!(v, vec![1, 2, 3]);
        }
        assert_eq!(asked.get(), 1, "one enumeration for fifty events");
        assert_eq!(counters.stats(), CacheStats { hits: 49, misses: 1 });
    }

    #[test]
    fn an_answer_older_than_the_ttl_is_asked_for_again() {
        let (mut cache, counters) = cache();
        let t0 = Instant::now();
        cache.get_or_fetch(&"a".to_string(), t0, || vec![1]);
        let v = cache.get_or_fetch(&"a".to_string(), t0 + TTL, || vec![2]); // exactly the ttl is already too old
        assert_eq!(v, vec![2]);
        assert_eq!(counters.stats(), CacheStats { hits: 0, misses: 2 });
    }

    #[test]
    fn keys_are_kept_apart_and_clear_forgets_them_all() {
        let (mut cache, _) = cache();
        let t0 = Instant::now();
        cache.get_or_fetch(&"a".to_string(), t0, || vec![1]);
        cache.get_or_fetch(&"b".to_string(), t0, || vec![2]);
        assert_eq!(cache.get_or_fetch(&"a".to_string(), t0, || vec![9]), vec![1]);
        assert_eq!(cache.get_or_fetch(&"b".to_string(), t0, || vec![9]), vec![2]);
        cache.clear();
        assert!(cache.is_empty());
        assert_eq!(cache.get_or_fetch(&"a".to_string(), t0, || vec![9]), vec![9]);
    }

    #[test]
    fn refresh_replaces_what_is_cached_and_counts_a_miss() {
        let (mut cache, counters) = cache();
        let t0 = Instant::now();
        cache.get_or_fetch(&"a".to_string(), t0, || vec![1]);
        assert_eq!(cache.refresh(&"a".to_string(), t0, || vec![2]), vec![2]);
        assert_eq!(cache.get_or_fetch(&"a".to_string(), t0, || vec![9]), vec![2]);
        assert_eq!((counters.stats(), cache.len()), (CacheStats { hits: 1, misses: 2 }, 1));
    }

    #[test]
    fn the_oldest_entry_goes_when_the_cache_is_full() {
        let (mut cache, _) = cache();
        let t0 = Instant::now();
        for i in 0..=MAX_ENTRIES {
            cache.get_or_fetch(&format!("k{i}"), t0, || vec![i as u32]);
        }
        assert_eq!(cache.len(), MAX_ENTRIES);
        assert_eq!(cache.get_or_fetch(&"k0".to_string(), t0, || vec![99]), vec![99], "the first was evicted");
    }

    // ---- locate: a tiny tree of numbers. parent(n) = n / 10, the root is 0, children of p are the numbers p*10 + 1.. in `kids`.
    struct Tree { kids: Vec<(u32, Vec<u32>)> }
    impl Tree {
        fn children(&self, p: u32) -> Vec<u32> { self.kids.iter().find(|(k, _)| *k == p).map(|(_, v)| v.clone()).unwrap_or_default() }
    }

    #[test]
    fn locate_finds_the_index_path_and_asks_once_per_level() {
        let t = Tree { kids: vec![(0, vec![10, 20]), (20, vec![201, 202, 203])] };
        let asked = Cell::new(0);
        let path = locate(&203u32, |e| Some(if *e >= 100 { e / 10 } else { 0 }), |p| *p == 0, &mut |p, _| { asked.set(asked.get() + 1); t.children(*p) }, 8);
        assert_eq!(path, Some(vec![1, 2]));
        assert_eq!(asked.get(), 2);
    }

    #[test]
    fn a_stale_list_that_misses_the_element_is_retried_fresh_before_giving_up() {
        // the cached list is old (no 204); the fresh one has it
        let stale = vec![201u32, 202, 203];
        let fresh = vec![201u32, 202, 203, 204];
        let calls = Cell::new((0, 0)); // (cached asks, fresh asks)
        let path = locate(
            &204u32,
            |e| Some(if *e >= 100 { e / 10 } else { 0 }),
            |p| *p == 0,
            &mut |p, f| {
                if *p == 0 { return vec![10, 20]; }
                let (c, fr) = calls.get();
                calls.set(if f { (c, fr + 1) } else { (c + 1, fr) });
                if f { fresh.clone() } else { stale.clone() }
            },
            8,
        );
        assert_eq!(path, Some(vec![1, 3]));
        assert_eq!(calls.get(), (1, 1));
    }

    #[test]
    fn locate_says_none_for_an_element_that_is_not_there_even_when_fresh_and_when_too_deep() {
        let t = Tree { kids: vec![(0, vec![10, 20])] };
        assert_eq!(locate(&999u32, |_| Some(0), |p| *p == 0, &mut |p, _| t.children(*p), 8), None, "not among the children");
        assert_eq!(locate(&7u32, |_| None, |p| *p == 0, &mut |p, _| t.children(*p), 8), None, "no parent");
        // never reaches the root within the depth
        assert_eq!(locate(&10u32, |_| Some(10), |p| *p == 0, &mut |_, _| vec![10], 3), None);
    }
}
