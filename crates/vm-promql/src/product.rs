//! What the single-node server has instead of tenants and partial responses. All of it takes no space and does nothing.
//!
//! The package `vm-promql-cluster` compiles the other files of this crate with its own `product.rs`, so both files must provide
//! the same items. `cache_reset.rs` is the only file which the cluster version lacks.
use std::time::Duration;

use anyhow::Result;
use vm_runtime::flag;

flag!(pub CACHE_TIMESTAMP_OFFSET: Duration, "search.cacheTimestampOffset", Duration::from_secs(5 * 60),
    "The maximum duration since the current time for response data, which is always queried from the original raw data, without using the response cache. Increase this value if you see gaps in responses due to time synchronization issues between VictoriaMetrics and data sources. See also -search.disableAutoCacheReset");

/// The part of the allowed memory for the rollup result cache.
pub(crate) const ROLLUP_RESULT_CACHE_MEMORY_DIVISOR: usize = 16;
/// The part of the allowed memory for the rollups of concurrent queries.
pub(crate) const ROLLUP_MEMORY_DIVISOR: usize = 4;
/// Whether repeated subexpressions are optimized only for the time ranges whose results are cached.
pub(crate) const OPTIMIZE_ONLY_CACHEABLE_TIME_RANGES: bool = true;

/// The owner of a series.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Tenant {}

impl Tenant {
    /// The size of the marshaled tenant.
    pub(crate) const SIZE: usize = 0;

    #[inline]
    pub(crate) fn marshal(self, _: &mut Vec<u8>) {}

    #[inline]
    pub(crate) fn unmarshal(src: &[u8]) -> Result<(Self, &[u8])> {
        Ok((Self {}, src))
    }
}

/// The prefix of a user-readable metric name.
impl std::fmt::Display for Tenant {
    fn fmt(&self, _: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        Ok(())
    }
}

/// The tenants whose data a query reads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueryTenants {}

impl QueryTenants {
    /// For the tests which both versions share.
    #[doc(hidden)]
    pub fn for_tests() -> Self {
        Self {}
    }

    /// The tenant of the series which the query makes up, such as numbers.
    pub(crate) fn of_generated_series(&self) -> Tenant {
        Tenant {}
    }

    /// Appends the tenants to a key of the rollup result cache.
    pub(crate) fn marshal_cache_key(&self, _: &mut Vec<u8>) {}

    pub(crate) fn owner(&self) -> QueryOwner {
        QueryOwner {}
    }
}

/// Who made a query, for the lists of queries.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) struct QueryOwner {}

impl QueryOwner {
    pub(crate) fn is(self, _: Tenant) -> bool {
        true
    }

    pub(crate) fn is_multi_tenant(self) -> bool {
        false
    }

    /// The fields of `/api/v1/status/active_queries` before and after the query.
    pub(crate) fn active_query_fields(self) -> (&'static str, &'static str) {
        ("", "")
    }

    /// The fields of `/api/v1/status/top_queries` before and after the ones which both versions have.
    pub(crate) fn top_query_fields(self, _list: &str) -> (&'static str, &'static str) {
        ("", "")
    }
}

/// Whether some data of a query is missing, since a part of the storage nodes is unavailable. There are no such nodes here.
#[derive(Clone, Debug, Default)]
pub struct PartialResponse {}

impl PartialResponse {
    /// Returns the flag for a part of the query. Setting it also sets `self`.
    pub(crate) fn child(&self) -> Self {
        Self {}
    }

    #[inline]
    pub fn is_set(&self) -> bool {
        false
    }
}

const _: () = assert!(size_of::<Tenant>() + size_of::<QueryTenants>() + size_of::<PartialResponse>() == 0);
