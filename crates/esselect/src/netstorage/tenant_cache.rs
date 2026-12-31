//! `tenant_cache.go`: the tenants found by the last multi-tenant queries.
use std::collections::BTreeSet;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use anyhow::{Context, Result};
use esm_http::auth::Token;
use esm_runtime::gofmt::Quoted;
use esm_runtime::querytracer::Tracer;
use esm_runtime::{clock, metrics};
use esm_storage::storage::TenantToken;
use esm_storage::storage::time::TimeRange;
use esm_util::timeutil::{add_jitter_to_duration, end_of_day, start_of_day};
use parking_lot::Mutex;

use super::context::RequestContext;
use super::flags::TENANT_CACHE_EXPIRE_DURATION;
use super::nodes::StorageNodes;

static CACHE: LazyLock<TenantsCache> = LazyLock::new(|| TenantsCache::new(*TENANT_CACHE_EXPIRE_DURATION.get()));

/// The cache for [`StorageNodes::tenants_cached`], with its metrics.
fn cache() -> &'static TenantsCache {
    static METRICS: LazyLock<()> = LazyLock::new(|| {
        let gauge = |name: &str, value: fn() -> u64| {
            let name = format!(r#"{name}{{type="multitenancy/tenants"}}"#);
            metrics::get_or_create_gauge(&name, move || value() as f64);
        };
        gauge("vm_cache_requests_total", || CACHE.requests.load(Ordering::Relaxed));
        gauge("vm_cache_misses_total", || CACHE.misses.load(Ordering::Relaxed));
        gauge("vm_cache_entries", || CACHE.items.lock().len() as u64);
    });
    LazyLock::force(&METRICS);
    &CACHE
}

impl StorageNodes {
    /// Returns the tenants which have data on the time range.
    pub(super) fn tenants_cached(
        &self,
        ctx: &RequestContext,
        qt: &Tracer,
        tr: TimeRange,
        may_cache: bool,
    ) -> Result<Vec<TenantToken>> {
        let qt = qt.new_child(format_args!("fetching tenants on timeRange={tr}"));
        let result = self.lookup_tenants(ctx, &qt, tr, may_cache);
        qt.done();
        result
    }

    fn lookup_tenants(
        &self,
        ctx: &RequestContext,
        qt: &Tracer,
        tr: TimeRange,
        may_cache: bool,
    ) -> Result<Vec<TenantToken>> {
        // Its metrics are shown even if it is disabled.
        let cache = cache();
        let use_cache = may_cache && !TENANT_CACHE_EXPIRE_DURATION.get().is_zero();
        if use_cache {
            let cached = cache.get(tr);
            qt.printf(format_args!("fetched {} tenants from cache", cached.len()));
            if !cached.is_empty() {
                return Ok(cached);
            }
        } else {
            qt.printf(format_args!("do not fetch list of tenants from cache"));
        }

        let tenants = self.tenants(ctx, qt, tr).context("cannot obtain tenants")?;
        qt.printf(format_args!("fetched {} tenants from storage", tenants.len()));
        if tenants.is_empty() {
            qt.printf(format_args!("no tenants found - don't cache this fetch"));
            return Ok(Vec::new());
        }
        let parse = |t: &String| {
            let Token { account_id, project_id } =
                Token::parse(t).with_context(|| format!("cannot parse tenant token {}", Quoted(t)))?;
            Ok(TenantToken { account_id, project_id })
        };
        let tenants = tenants.iter().map(parse).collect::<Result<Vec<_>>>()?;
        if use_cache {
            cache.put(tr, tenants.clone());
            qt.printf(format_args!("put {} tenants into cache", tenants.len()));
        } else {
            qt.printf(format_args!("do not put list of tenants into cache"));
        }
        Ok(tenants)
    }
}

struct CacheItem {
    tenants: Vec<TenantToken>,
    tr: TimeRange,
    /// On `clock::monotonic_nanos`.
    expires: i64,
}

struct TenantsCache {
    items: Mutex<Vec<CacheItem>>,
    item_expiration: Duration,
    requests: AtomicU64,
    misses: AtomicU64,
}

impl TenantsCache {
    fn new(item_expiration: Duration) -> Self {
        Self { items: Mutex::default(), item_expiration, requests: AtomicU64::new(0), misses: AtomicU64::new(0) }
    }

    fn put(&self, tr: TimeRange, tenants: Vec<TenantToken>) {
        let ttl = i64::try_from(add_jitter_to_duration(self.item_expiration).as_nanos()).unwrap_or(i64::MAX);
        let expires = clock::monotonic_nanos().saturating_add(ttl);
        self.items.lock().push(CacheItem { tenants, tr: align_to_days(tr), expires });
    }

    /// Returns the tenants of all the items which cover the time range.
    fn get(&self, tr: TimeRange) -> Vec<TenantToken> {
        self.requests.fetch_add(1, Ordering::Relaxed);
        let tr = align_to_days(tr);
        let now = clock::monotonic_nanos();
        let mut items = self.items.lock();
        items.retain(|item| item.expires >= now);
        let tenants: BTreeSet<(u32, u32)> = items
            .iter()
            .filter(|item| is_within(tr, item.tr))
            .flat_map(|item| item.tenants.iter().map(|t| (t.account_id, t.project_id)))
            .collect();
        if tenants.is_empty() {
            self.misses.fetch_add(1, Ordering::Relaxed);
        }
        tenants.into_iter().map(|(account_id, project_id)| TenantToken { account_id, project_id }).collect()
    }
}

/// Extends the time range to whole days.
fn align_to_days(tr: TimeRange) -> TimeRange {
    TimeRange { min_timestamp: start_of_day(tr.min_timestamp), max_timestamp: end_of_day(tr.max_timestamp) }
}

/// Whether `inner` is fully within `outer`.
fn is_within(inner: TimeRange, outer: TimeRange) -> bool {
    inner.min_timestamp >= outer.min_timestamp && inner.max_timestamp <= outer.max_timestamp
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tr(min_timestamp: i64, max_timestamp: i64) -> TimeRange {
        TimeRange { min_timestamp, max_timestamp }
    }

    fn tokens(ids: &[(u32, u32)]) -> Vec<TenantToken> {
        ids.iter().map(|&(account_id, project_id)| TenantToken { account_id, project_id }).collect()
    }

    const DAY: i64 = 24 * 3600 * 1000;

    #[test]
    fn fetching_tenants() {
        let tc = TenantsCache::new(Duration::from_secs(5));
        tc.put(tr(0, 0), tokens(&[(1, 1), (1, 0)]));
        tc.put(tr(0, DAY - 1), tokens(&[(1, 1), (1, 0)]));
        tc.put(tr(DAY, 2 * DAY - 1), tokens(&[(2, 1), (2, 0)]));
        tc.put(tr(2 * DAY, 3 * DAY - 1), tokens(&[(3, 1), (3, 0)]));

        let f = |min, max, expected: &[(u32, u32)]| {
            let mut expected = expected.to_vec();
            expected.sort_unstable();
            assert_eq!(tc.get(tr(min, max)), tokens(&expected), "[{min}..{max}]");
        };

        // Basic time range coverage
        f(0, 0, &[(1, 1), (1, 0)]);
        f(0, 100, &[(1, 1), (1, 0)]);
        f(DAY, DAY, &[(2, 1), (2, 0)]);
        f(2 * DAY, 2 * DAY, &[(3, 1), (3, 0)]);
        f(3 * DAY, 3 * DAY + 1, &[]);

        // Time range inside existing range
        f(DAY / 2, DAY / 2 + 100, &[(1, 1), (1, 0)]);
        f(DAY + DAY / 2, DAY + DAY / 2 + 100, &[(2, 1), (2, 0)]);
        f(0, DAY / 2, &[(1, 1), (1, 0)]);
        f(DAY / 2, DAY - 1, &[(1, 1), (1, 0)]);

        // No single item to cover full range
        f(0, 2 * DAY - 1, &[]);
        f(DAY / 2, DAY + DAY / 2, &[]);
    }

    #[test]
    fn is_within() {
        let f = |inner, outer, expected| assert_eq!(super::is_within(inner, outer), expected, "{inner:?} {outer:?}");
        f(tr(0, 0), tr(0, 150), true);
        f(tr(0, 100), tr(0, 150), true);
        f(tr(50, 80), tr(50, 150), true);

        f(tr(0, 50), tr(60, 100), false);
        f(tr(100, 150), tr(60, 80), false);
    }

    #[test]
    fn drops_expired_items() {
        let tc = TenantsCache::new(Duration::ZERO);
        tc.put(tr(0, 0), tokens(&[(1, 1)]));
        std::thread::sleep(Duration::from_millis(1));
        assert!(tc.get(tr(0, 0)).is_empty() && tc.items.lock().is_empty());
        assert_eq!((tc.requests.into_inner(), tc.misses.into_inner()), (1, 1));
    }
}
