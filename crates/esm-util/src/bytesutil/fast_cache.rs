//! Caches for the results of expensive string functions.
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use super::internstring::{CACHE_EXPIRE_DURATION, is_skip_cache};
use super::prehashed::Shards;
use crate::fasttime;

const SHARDS: usize = 8;

struct Entry<V> {
    last_access_time: AtomicU64,
    value: V,
}

/// A `byte string -> V` cache which drops the items not accessed for the expire duration.
struct FastCache<V> {
    last_cleanup_time: AtomicU64,
    m: Shards<(Box<[u8]>, Entry<V>), SHARDS>,
}

impl<V: Clone> FastCache<V> {
    fn new() -> Self {
        Self { last_cleanup_time: AtomicU64::new(fasttime::unix_timestamp()), m: Shards::new() }
    }

    fn get_or_insert(&self, s: &[u8], f: impl FnOnce() -> V) -> V {
        self.with(s, f, V::clone)
    }

    /// Calls `read` on the cached value of `s`, computing it with `f` if it is missing. On a hit
    /// `read` runs under the shard lock, so it must be short and must not use this cache.
    fn with<R>(&self, s: &[u8], f: impl FnOnce() -> V, read: impl FnOnce(&V) -> R) -> R {
        let ct = fasttime::unix_timestamp();
        let (h, shard) = self.m.shard(s);
        if let Some((k, e)) = shard.read().get(&h)
            && **k == *s
        {
            // Update the access time at most once per 10 seconds to avoid cache line bouncing.
            if e.last_access_time.load(Ordering::Relaxed) + 10 < ct {
                e.last_access_time.store(ct, Ordering::Relaxed);
            }
            return read(&e.value);
        }
        let value = f();
        let entry = Entry { last_access_time: AtomicU64::new(ct), value: value.clone() };
        shard.write().insert(h, (s.into(), entry));

        if need_cleanup(&self.last_cleanup_time, ct) {
            let deadline = ct.saturating_sub(CACHE_EXPIRE_DURATION.get().as_secs());
            for shard in &self.m.shards {
                shard.write().retain(|_, (_, e)| e.last_access_time.load(Ordering::Relaxed) >= deadline);
            }
        }
        read(&value)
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

type MatchFunc<S> = Box<dyn Fn(&S) -> bool + Send + Sync>;

/// Caches the results of a slow string matcher.
///
/// `S` is `str`, or `[u8]` for the strings which may not be valid UTF-8.
pub struct FastStringMatcher<S: ?Sized = str> {
    cache: FastCache<bool>,
    match_func: MatchFunc<S>,
}

impl<S: ?Sized + AsRef<[u8]>> FastStringMatcher<S> {
    /// `match_func` must return the same result for the same input.
    pub fn new(match_func: impl Fn(&S) -> bool + Send + Sync + 'static) -> Self {
        Self { cache: FastCache::new(), match_func: Box::new(match_func) }
    }

    pub fn matches(&self, s: &S) -> bool {
        if is_skip_cache(s.as_ref()) {
            return (self.match_func)(s);
        }
        self.cache.get_or_insert(s.as_ref(), || (self.match_func)(s))
    }
}

type TransformFunc<S> = Box<dyn Fn(&S) -> <S as ToOwned>::Owned + Send + Sync>;

/// Caches the results of a slow string transformation.
///
/// `S` is `str`, or `[u8]` for the strings which may not be valid UTF-8.
pub struct FastStringTransformer<S: ?Sized + ToOwned = str> {
    cache: FastCache<Arc<S>>,
    transform_func: TransformFunc<S>,
}

impl<S> FastStringTransformer<S>
where
    S: ?Sized + AsRef<[u8]> + ToOwned,
    Arc<S>: From<S::Owned>,
{
    /// `transform_func` must return the same result for the same input.
    pub fn new(transform_func: impl Fn(&S) -> S::Owned + Send + Sync + 'static) -> Self {
        Self { cache: FastCache::new(), transform_func: Box::new(transform_func) }
    }

    pub fn transform(&self, s: &S) -> Arc<S> {
        if is_skip_cache(s.as_ref()) {
            return (self.transform_func)(s).into();
        }
        self.cache.get_or_insert(s.as_ref(), || (self.transform_func)(s).into())
    }

    /// Calls `read` on the transformation of `s`. Unlike [`FastStringTransformer::transform`] it
    /// doesn't touch the reference count of the result. `read` must be short and must not use
    /// this transformer.
    pub fn transform_with<R>(&self, s: &S, read: impl FnOnce(&S) -> R) -> R {
        if is_skip_cache(s.as_ref()) {
            let value: Arc<S> = (self.transform_func)(s).into();
            return read(&value);
        }
        self.cache.with(s.as_ref(), || (self.transform_func)(s).into(), |v| read(v))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fast_string_matcher() {
        let fsm = FastStringMatcher::new(|s: &str| s.starts_with("foo"));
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
                fst.transform_with(s, |got| assert_eq!(got, expected, "transform_with({s:?}) at iteration {i}"));
            }
        };
        f("", "");
        f("foo", "FOO");
        f("a_b-C", "A_B-C");
    }
}
