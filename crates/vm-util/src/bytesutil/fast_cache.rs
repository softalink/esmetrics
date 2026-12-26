//! Caches for the results of expensive string functions.
use std::collections::HashMap;
use std::hash::{BuildHasher, RandomState};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use parking_lot::RwLock;

use super::internstring::{CACHE_EXPIRE_DURATION, is_skip_cache};
use crate::fasttime;

const SHARDS: usize = 8;

struct Entry<V> {
    last_access_time: AtomicU64,
    value: V,
}

type Shard<V> = RwLock<HashMap<Box<str>, Entry<V>>>;

/// A `string -> V` cache which drops the items not accessed for the expire duration.
struct FastCache<V> {
    last_cleanup_time: AtomicU64,
    hasher: RandomState,
    shards: [Shard<V>; SHARDS],
}

impl<V: Clone> FastCache<V> {
    fn new() -> Self {
        Self {
            last_cleanup_time: AtomicU64::new(fasttime::unix_timestamp()),
            hasher: RandomState::new(),
            shards: std::array::from_fn(|_| Shard::default()),
        }
    }

    fn get_or_insert(&self, s: &str, f: impl FnOnce() -> V) -> V {
        let ct = fasttime::unix_timestamp();
        let shard = &self.shards[self.hasher.hash_one(s) as usize % SHARDS];
        if let Some(e) = shard.read().get(s) {
            // Update the access time at most once per 10 seconds to avoid cache line bouncing.
            if e.last_access_time.load(Ordering::Relaxed) + 10 < ct {
                e.last_access_time.store(ct, Ordering::Relaxed);
            }
            return e.value.clone();
        }
        let value = f();
        let entry = Entry { last_access_time: AtomicU64::new(ct), value: value.clone() };
        shard.write().insert(s.into(), entry);

        if need_cleanup(&self.last_cleanup_time, ct) {
            let deadline = ct.saturating_sub(CACHE_EXPIRE_DURATION.get().as_secs());
            for shard in &self.shards {
                shard.write().retain(|_, e| e.last_access_time.load(Ordering::Relaxed) >= deadline);
            }
        }
        value
    }
}

/// Returns true for a single caller per 61 seconds.
fn need_cleanup(last_cleanup_time: &AtomicU64, current_time: u64) -> bool {
    let lct = last_cleanup_time.load(Ordering::Relaxed);
    if lct + 61 >= current_time {
        return false;
    }
    last_cleanup_time.compare_exchange(lct, current_time, Ordering::Relaxed, Ordering::Relaxed).is_ok()
}

type MatchFunc = Box<dyn Fn(&str) -> bool + Send + Sync>;

/// Caches the results of a slow string matcher.
pub struct FastStringMatcher {
    cache: FastCache<bool>,
    match_func: MatchFunc,
}

impl FastStringMatcher {
    /// `match_func` must return the same result for the same input.
    pub fn new(match_func: impl Fn(&str) -> bool + Send + Sync + 'static) -> Self {
        Self { cache: FastCache::new(), match_func: Box::new(match_func) }
    }

    pub fn matches(&self, s: &str) -> bool {
        if is_skip_cache(s) {
            return (self.match_func)(s);
        }
        self.cache.get_or_insert(s, || (self.match_func)(s))
    }
}

type TransformFunc = Box<dyn Fn(&str) -> String + Send + Sync>;

/// Caches the results of a slow string transformation.
pub struct FastStringTransformer {
    cache: FastCache<Arc<str>>,
    transform_func: TransformFunc,
}

impl FastStringTransformer {
    /// `transform_func` must return the same result for the same input.
    pub fn new(transform_func: impl Fn(&str) -> String + Send + Sync + 'static) -> Self {
        Self { cache: FastCache::new(), transform_func: Box::new(transform_func) }
    }

    pub fn transform(&self, s: &str) -> Arc<str> {
        if is_skip_cache(s) {
            return (self.transform_func)(s).into();
        }
        self.cache.get_or_insert(s, || (self.transform_func)(s).into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fast_string_matcher() {
        let fsm = FastStringMatcher::new(|s| s.starts_with("foo"));
        let f = |s: &str, expected: bool| {
            for i in 0..10 {
                assert_eq!(fsm.matches(s), expected, "matches({s:?}) at iteration {i}");
            }
        };
        f("", false);
        f("foo", true);
        f("a_b-C", false);
        f("foobar", true);
    }

    #[test]
    fn need_cleanup() {
        let f = |last_cleanup_time: u64, current_time: u64, expected: bool| {
            let lct = AtomicU64::new(last_cleanup_time);
            let result = super::need_cleanup(&lct, current_time);
            assert_eq!(result, expected, "need_cleanup({last_cleanup_time}, {current_time})");
            let want = if result { current_time } else { last_cleanup_time };
            assert_eq!(lct.load(Ordering::Relaxed), want);
        };
        f(0, 0, false);
        f(0, 61, false);
        f(0, 62, true);
        f(10, 100, true);
    }

    #[test]
    fn fast_string_transformer() {
        let fst = FastStringTransformer::new(str::to_uppercase);
        let f = |s: &str, expected: &str| {
            for i in 0..10 {
                assert_eq!(&*fst.transform(s), expected, "transform({s:?}) at iteration {i}");
            }
        };
        f("", "");
        f("foo", "FOO");
        f("a_b-C", "A_B-C");
    }
}
