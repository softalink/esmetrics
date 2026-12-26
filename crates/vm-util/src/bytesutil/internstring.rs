//! String interning with expiration, <https://en.wikipedia.org/wiki/String_interning>.
use std::collections::hash_map::Entry;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use super::prehashed::Shards;
use crate::fasttime;

vm_runtime::flag!(pub INTERN_STRING_MAX_LEN: usize, "internStringMaxLen", 500,
    "The maximum length for strings to intern. A lower limit may save memory at the cost of higher CPU usage. See https://en.wikipedia.org/wiki/String_interning . See also -internStringDisableCache and -internStringCacheExpireDuration");
vm_runtime::flag!(pub DISABLE_CACHE: bool, "internStringDisableCache", false,
    "Whether to disable caches for interned strings. This may reduce memory usage at the cost of higher CPU usage. See https://en.wikipedia.org/wiki/String_interning . See also -internStringCacheExpireDuration and -internStringMaxLen");
vm_runtime::flag!(pub CACHE_EXPIRE_DURATION: Duration, "internStringCacheExpireDuration", Duration::from_secs(6 * 60),
    "The expiry duration for caches for interned strings. See https://en.wikipedia.org/wiki/String_interning . See also -internStringMaxLen and -internStringDisableCache");

const SHARDS: usize = 16;

struct InternMap {
    /// The interned strings and their deadlines in unix seconds.
    m: Shards<(Arc<str>, u64), SHARDS>,
    last_cleanup_time: AtomicU64,
}

static ISM: LazyLock<InternMap> =
    LazyLock::new(|| InternMap { m: Shards::new(), last_cleanup_time: AtomicU64::new(fasttime::unix_timestamp()) });

pub(super) fn is_skip_cache(s: &str) -> bool {
    *DISABLE_CACHE.get() || s.len() > *INTERN_STRING_MAX_LEN.get()
}

impl InternMap {
    fn intern(&self, s: &str) -> Arc<str> {
        let (h, shard) = self.m.shard(s);
        if let Some((k, _)) = shard.read().get(&h)
            && **k == *s
        {
            return Arc::clone(k);
        }
        let now = fasttime::unix_timestamp();
        let expire = CACHE_EXPIRE_DURATION.get().as_secs_f64().round() as u64;
        let interned = match shard.write().entry(h) {
            // Registered by a concurrent thread. A colliding string isn't interned.
            Entry::Occupied(e) if *e.get().0 == *s => Arc::clone(&e.get().0),
            Entry::Occupied(_) => Arc::from(s),
            Entry::Vacant(e) => Arc::clone(&e.insert((Arc::from(s), now + expire)).0),
        };
        self.cleanup(now, expire / 2);
        interned
    }

    /// Drops expired strings once per `interval` seconds. Runs on the slow path of [`Self::intern`].
    fn cleanup(&self, now: u64, interval: u64) {
        let last = self.last_cleanup_time.load(Ordering::Relaxed);
        if last + interval >= now
            || self.last_cleanup_time.compare_exchange(last, now, Ordering::Relaxed, Ordering::Relaxed).is_err()
        {
            return;
        }
        for shard in &self.m.shards {
            let mut m = shard.write();
            m.retain(|_, (_, deadline)| *deadline > now);
            let keep = m.len() * 2;
            m.shrink_to(keep);
        }
    }
}

/// Returns the interned copy of `s`, which reduces the amount of allocated memory.
pub fn intern_string(s: &str) -> Arc<str> {
    if is_skip_cache(s) {
        return Arc::from(s);
    }
    ISM.intern(s)
}

/// Interns `b` as a string. Invalid UTF-8 sequences are replaced with U+FFFD.
pub fn intern_bytes(b: &[u8]) -> Arc<str> {
    intern_string(&String::from_utf8_lossy(b))
}

/// Returns the string representation of `n` without allocations on repeated calls.
pub fn itoa(n: i64) -> Arc<str> {
    let mut buf = [0u8; 20];
    let mut pos = buf.len();
    let mut u = n.unsigned_abs();
    loop {
        pos -= 1;
        buf[pos] = b'0' + (u % 10) as u8;
        u /= 10;
        if u == 0 {
            break;
        }
    }
    if n < 0 {
        pos -= 1;
        buf[pos] = b'-';
    }
    intern_bytes(&buf[pos..])
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    fn check_intern_string() {
        for i in 0..1000 {
            let s = format!("foo_{i}");
            assert_eq!(&*intern_string(&s), s);
        }
    }

    #[test]
    fn intern_string_serial() {
        check_intern_string();
    }

    #[test]
    fn intern_string_concurrent() {
        let start = Instant::now();
        std::thread::scope(|s| {
            for _ in 0..5 {
                s.spawn(check_intern_string);
            }
        });
        assert!(start.elapsed() < Duration::from_secs(5), "timeout");
    }

    #[test]
    fn itoa() {
        let f = |n: i64, expected: &str| {
            for _ in 0..5 {
                assert_eq!(&*super::itoa(n), expected);
            }
        };
        f(0, "0");
        f(1, "1");
        f(-123, "-123");
        f(343432, "343432");
    }
}
