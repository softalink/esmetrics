//! Cache of compiled regexps (`regexp_cache.go`).
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, OnceLock};

use anyhow::{Result, anyhow};
use esm_util::regexutil::syntax;
use parking_lot::RwLock;

use crate::go_regex::Regexp;

/// Returns compiled regexp `^(?:re)$`.
pub fn compile_regexp_anchored(re: &str) -> Result<Arc<Regexp>> {
    compile_regexp(&format!("^(?:{re})$"))
}

/// Returns the compiled regexp `re`, which has the Go syntax. The result is cached.
pub fn compile_regexp(re: &str) -> Result<Arc<Regexp>> {
    cached_regexp(re).compiled(re).map_err(|err| anyhow!("{err}"))
}

/// Verifies that Go compiles `^(?:re)$`, and returns its error otherwise. The result is cached.
pub(crate) fn check_regexp_anchored(re: &str) -> Result<()> {
    cached_regexp(&format!("^(?:{re})$")).syntax.clone().map_err(|err| anyhow!("{err}"))
}

fn cached_regexp(re: &str) -> Arc<RegexpCacheValue> {
    REGEXP_CACHE.get(re).unwrap_or_else(|| {
        let rcv = Arc::new(RegexpCacheValue::compile(re));
        REGEXP_CACHE.put(re, Arc::clone(&rcv));
        rcv
    })
}

/// The limit on the number of chars stored in regexp cache across all entries.
///
/// We limit by number of chars since calculating the exact size of each regexp is problematic,
/// while using chars seems like universal approach for short and long regexps.
const REGEXP_CACHE_CHARS_MAX: usize = 1_000_000;

static REGEXP_CACHE: LazyLock<Arc<RegexpCache>> = LazyLock::new(|| {
    let rc = Arc::new(RegexpCache::new(REGEXP_CACHE_CHARS_MAX));
    let gauge = |name: &str, f: fn(&RegexpCache) -> f64| {
        let rc = Arc::clone(&rc);
        let name = format!("{name}{{type=\"promql/regexp\"}}");
        esm_runtime::metrics::register_gauge(&name, move || f(&rc));
    };
    gauge("vm_cache_requests_total", |rc| rc.requests() as f64);
    gauge("vm_cache_misses_total", |rc| rc.misses() as f64);
    gauge("vm_cache_entries", |rc| rc.len() as f64);
    gauge("vm_cache_chars_current", |rc| rc.chars_current() as f64);
    gauge("vm_cache_chars_max", |rc| rc.chars_limit as f64);
    rc
});

/// Registers the regexp cache metrics, which Go does on startup.
pub fn register_regexp_cache_metrics() {
    LazyLock::force(&REGEXP_CACHE);
}

pub(crate) struct RegexpCacheValue {
    /// Whether Go accepts the regexp. The `regex` crate has other limits.
    syntax: Result<(), String>,
    /// Built on the first use, since label filters are matched by the storage on its own.
    r: OnceLock<Result<Arc<Regexp>, String>>,
}

impl RegexpCacheValue {
    pub(crate) fn compile(re: &str) -> Self {
        let syntax = syntax::parse(re, syntax::flags::PERL).map(drop).map_err(|err| err.to_string());
        Self { syntax, r: OnceLock::new() }
    }

    /// `re` must be the same as in [`Self::compile`].
    pub(crate) fn compiled(&self, re: &str) -> Result<Arc<Regexp>, String> {
        self.syntax.clone()?;
        self.r.get_or_init(|| Regexp::new(re).map(Arc::new).map_err(|err| err.to_string())).clone()
    }
}

#[derive(Default)]
struct Entries {
    m: HashMap<String, Arc<RegexpCacheValue>>,
    /// The total number of chars of the stored regexps. It is used for memory usage estimation.
    chars_current: usize,
}

pub(crate) struct RegexpCache {
    requests: AtomicU64,
    misses: AtomicU64,

    /// The maximum number of chars the cache can store.
    chars_limit: usize,

    entries: RwLock<Entries>,
}

impl RegexpCache {
    pub(crate) fn new(chars_limit: usize) -> Self {
        Self { requests: AtomicU64::new(0), misses: AtomicU64::new(0), chars_limit, entries: RwLock::default() }
    }

    pub(crate) fn requests(&self) -> u64 {
        self.requests.load(Ordering::Relaxed)
    }

    pub(crate) fn misses(&self) -> u64 {
        self.misses.load(Ordering::Relaxed)
    }

    pub(crate) fn len(&self) -> usize {
        self.entries.read().m.len()
    }

    pub(crate) fn chars_current(&self) -> usize {
        self.entries.read().chars_current
    }

    pub(crate) fn get(&self, regexp: &str) -> Option<Arc<RegexpCacheValue>> {
        self.requests.fetch_add(1, Ordering::Relaxed);
        let rcv = self.entries.read().m.get(regexp).cloned();
        if rcv.is_none() {
            self.misses.fetch_add(1, Ordering::Relaxed);
        }
        rcv
    }

    pub(crate) fn put(&self, regexp: &str, rcv: Arc<RegexpCacheValue>) {
        let mut guard = self.entries.write();
        let entries = &mut *guard;

        // rcv may already be registered by a concurrent thread
        if let Some(existing) = entries.m.get_mut(regexp) {
            *existing = rcv;
            return;
        }
        if entries.chars_current > self.chars_limit {
            // Remove items accounting for 10% chars from the cache. Go evicts in random map order,
            // as does the iteration order of HashMap.
            let mut overflow = (self.chars_limit as f64 * 0.1) as isize;
            let mut done = false;
            let chars_current = &mut entries.chars_current;
            entries.m.retain(|k, _| {
                if done {
                    return true;
                }
                overflow -= k.len() as isize;
                *chars_current -= k.len();
                done = overflow <= 0;
                false
            });
        }
        entries.m.insert(regexp.to_owned(), rcv);
        entries.chars_current += regexp.len();
    }
}
