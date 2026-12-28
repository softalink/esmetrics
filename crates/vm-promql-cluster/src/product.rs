//! The tenants and the partial responses of the cluster version. It has the same items as `product.rs` of `vm-promql`.
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::{Result, bail};
use vm_encoding::encoding::marshal_uint32;
use vm_runtime::flag;

flag!(pub CACHE_TIMESTAMP_OFFSET: Duration, "search.cacheTimestampOffset", Duration::from_secs(5 * 60),
    "The maximum duration since the current time for response data, which is always queried from the original raw data, without using the response cache. Increase this value if you see gaps in responses due to time synchronization issues between VictoriaMetrics and data sources");

/// The part of the allowed memory for the rollup result cache.
pub(crate) const ROLLUP_RESULT_CACHE_MEMORY_DIVISOR: usize = 8;
/// The part of the allowed memory for the rollups of concurrent queries.
pub(crate) const ROLLUP_MEMORY_DIVISOR: usize = 2;
/// Whether repeated subexpressions are optimized only for the time ranges whose results are cached.
pub(crate) const OPTIMIZE_ONLY_CACHEABLE_TIME_RANGES: bool = false;

/// The owner of a series.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Tenant {
    pub account_id: u32,
    pub project_id: u32,
}

impl Tenant {
    /// The size of the marshaled tenant.
    pub(crate) const SIZE: usize = 8;

    pub(crate) fn marshal(self, dst: &mut Vec<u8>) {
        marshal_uint32(dst, self.account_id);
        marshal_uint32(dst, self.project_id);
    }

    pub(crate) fn unmarshal(src: &[u8]) -> Result<(Self, &[u8])> {
        let Some((&[a0, a1, a2, a3, p0, p1, p2, p3], tail)) = src.split_first_chunk() else {
            bail!("cannot unmarshal AccountID, ProjectID from {} bytes; need at least 8 bytes", src.len());
        };
        let account_id = u32::from_be_bytes([a0, a1, a2, a3]);
        let project_id = u32::from_be_bytes([p0, p1, p2, p3]);
        Ok((Self { account_id, project_id }, tail))
    }
}

/// The prefix of a user-readable metric name.
impl std::fmt::Display for Tenant {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "AccountID={}, ProjectID={}, ", self.account_id, self.project_id)
    }
}

/// The tenants whose data a query reads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QueryTenants {
    /// The query of a tenant. The found series belong to it.
    Single(Tenant),
    /// The query for several tenants. The found series have the labels `vm_account_id` and `vm_project_id` instead of a tenant.
    Multi(Arc<[Tenant]>),
}

impl QueryTenants {
    /// For the tests which both versions share.
    #[doc(hidden)]
    pub fn for_tests() -> Self {
        Self::Single(Tenant { account_id: 333, project_id: 843 })
    }

    /// The tenant of the series which the query makes up, such as numbers.
    pub(crate) fn of_generated_series(&self) -> Tenant {
        match self {
            Self::Single(tenant) => *tenant,
            Self::Multi(_) => Tenant::default(),
        }
    }

    /// Appends the tenants to a key of the rollup result cache.
    ///
    /// The results of multi-tenant queries depend on the filters by tenant, which other parts of the key hold: the query and the extra
    /// filters of the request. Go adds nothing to the key of these queries, so a query of a tenant could have the same key.
    /// The first byte rules this out.
    pub(crate) fn marshal_cache_key(&self, dst: &mut Vec<u8>) {
        match self {
            Self::Single(tenant) => tenant.marshal(dst),
            Self::Multi(_) => {
                if let Some(key_type) = dst.last_mut() {
                    *key_type |= MULTI_TENANT_KEY;
                }
            }
        }
    }

    pub(crate) fn owner(&self) -> QueryOwner {
        QueryOwner { tenant: self.of_generated_series(), is_multi_tenant: matches!(self, Self::Multi(_)) }
    }
}

/// Marks the type of the cache keys of multi-tenant queries.
const MULTI_TENANT_KEY: u8 = 0x80;

/// Who made a query, for the lists of queries. As in Go, multi-tenant queries are listed for the tenant 0:0 too.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) struct QueryOwner {
    tenant: Tenant,
    is_multi_tenant: bool,
}

impl QueryOwner {
    pub(crate) fn is(self, tenant: Tenant) -> bool {
        self.tenant == tenant
    }

    pub(crate) fn is_multi_tenant(self) -> bool {
        self.is_multi_tenant
    }

    /// The fields of `/api/v1/status/active_queries` before and after the query.
    pub(crate) fn active_query_fields(self) -> (String, String) {
        let Tenant { account_id, project_id } = self.tenant;
        (
            format!(r#""account_id":"{account_id}","project_id":"{project_id}","#),
            format!(r#","is_multitenant":{}"#, self.is_multi_tenant),
        )
    }

    /// The fields of `/api/v1/status/top_queries` before and after the ones which both versions have.
    pub(crate) fn top_query_fields(self, list: &str) -> (String, String) {
        let Tenant { account_id, project_id } = self.tenant;
        // Go has a space in one of the lists.
        let space = if list == "topByAvgDuration" { " " } else { "" };
        (
            format!(r#""accountID":{account_id},"projectID":{project_id},"#),
            format!(r#","multiTenant":{space}{}"#, self.is_multi_tenant),
        )
    }
}

/// Whether some data of a query is missing, since a part of the storage nodes is unavailable. The clones share the state.
#[derive(Clone, Debug, Default)]
pub struct PartialResponse(Arc<PartialNode>);

#[derive(Debug, Default)]
struct PartialNode {
    is_set: AtomicBool,
    parent: Option<PartialResponse>,
}

impl PartialResponse {
    /// Returns the flag for a part of the query. Setting it also sets `self`.
    pub(crate) fn child(&self) -> Self {
        Self(Arc::new(PartialNode { is_set: AtomicBool::new(false), parent: Some(self.clone()) }))
    }

    pub fn is_set(&self) -> bool {
        self.0.is_set.load(Ordering::Relaxed)
    }

    pub fn set(&self) {
        let mut next = Some(self);
        while let Some(partial) = next {
            partial.0.is_set.store(true, Ordering::Relaxed);
            next = partial.0.parent.as_ref();
        }
    }
}
