//! A cache of parsed queries, locked per bucket (`parse_cache.go`).
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock};

use esm_runtime::metrics;
use metricsql::Expr;
use parking_lot::RwLock;
use xxhash_rust::xxh64::xxh64;

const PARSE_BUCKET_COUNT: usize = 128;
const PARSE_CACHE_MAX_LEN: usize = 10_000;
const PARSE_BUCKET_MAX_LEN: usize = PARSE_CACHE_MAX_LEN / PARSE_BUCKET_COUNT;
const PARSE_BUCKET_FREE_PERCENT: f64 = 0.1;

/// The outcome of parsing a query: the expression or the parse error message.
pub struct ParseCacheValue {
    pub e: Result<Arc<Expr>, String>,
}

struct ParseBucket {
    m: RwLock<HashMap<String, Arc<ParseCacheValue>>>,
    requests: AtomicU64,
    misses: AtomicU64,
}

impl ParseBucket {
    fn new() -> Self {
        Self {
            m: RwLock::new(HashMap::with_capacity(PARSE_BUCKET_MAX_LEN)),
            requests: AtomicU64::new(0),
            misses: AtomicU64::new(0),
        }
    }

    fn len(&self) -> u64 {
        self.m.read().len() as u64
    }

    fn get(&self, q: &str) -> Option<Arc<ParseCacheValue>> {
        self.requests.fetch_add(1, Ordering::Relaxed);
        let pcv = self.m.read().get(q).cloned();
        if pcv.is_none() {
            self.misses.fetch_add(1, Ordering::Relaxed);
        }
        pcv
    }

    fn put(&self, q: &str, pcv: Arc<ParseCacheValue>) {
        let mut m = self.m.write();
        if m.len() > PARSE_BUCKET_MAX_LEN {
            // Remove a part of the items from the bucket.
            let overflow = (m.len() as f64 * PARSE_BUCKET_FREE_PERCENT) as usize;
            let keys: Vec<String> = m.keys().take(overflow.max(1)).cloned().collect();
            for k in keys {
                m.remove(&k);
            }
        }
        m.insert(q.to_owned(), pcv);
    }
}

pub struct ParseCache {
    buckets: Vec<ParseBucket>,
}

impl Default for ParseCache {
    fn default() -> Self {
        Self { buckets: (0..PARSE_BUCKET_COUNT).map(|_| ParseBucket::new()).collect() }
    }
}

impl ParseCache {
    fn bucket(&self, q: &str) -> &ParseBucket {
        &self.buckets[(xxh64(q.as_bytes(), 0) % PARSE_BUCKET_COUNT as u64) as usize]
    }

    pub fn put(&self, q: &str, pcv: Arc<ParseCacheValue>) {
        self.bucket(q).put(q, pcv);
    }

    pub fn get(&self, q: &str) -> Option<Arc<ParseCacheValue>> {
        self.bucket(q).get(q)
    }

    pub fn requests(&self) -> u64 {
        self.buckets.iter().map(|b| b.requests.load(Ordering::Relaxed)).sum()
    }

    pub fn misses(&self) -> u64 {
        self.buckets.iter().map(|b| b.misses.load(Ordering::Relaxed)).sum()
    }

    pub fn len(&self) -> u64 {
        self.buckets.iter().map(ParseBucket::len).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

static PARSE_CACHE: LazyLock<ParseCache> = LazyLock::new(ParseCache::default);

/// The process-wide cache.
pub fn global() -> &'static ParseCache {
    &PARSE_CACHE
}

/// Exports the metrics of the global cache. Go registers them at init.
pub fn register_metrics() {
    metrics::register_gauge(r#"vm_cache_requests_total{type="promql/parse"}"#, || global().requests() as f64);
    metrics::register_gauge(r#"vm_cache_misses_total{type="promql/parse"}"#, || global().misses() as f64);
    metrics::register_gauge(r#"vm_cache_entries{type="promql/parse"}"#, || global().len() as f64);
}

#[cfg(test)]
#[path = "parse_cache_tests.rs"]
mod tests;
