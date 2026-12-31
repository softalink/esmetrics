//! The tenant of a series in the cluster version. It has the same items as `tenant.rs` of `esm-storage`.
use std::collections::HashMap;

use anyhow::{Result, bail, ensure};
use esm_encoding::encoding;
use esm_util::uint64set::Set;

use crate::storage::TenantToken;

/// The limit on the number of series used by queries without a limit. Zero means the limit of vmstorage.
pub(crate) const DEFAULT_MAX_METRICS: usize = 0;

/// The text of `ReadOnlyError`. `vminsert` recognizes a node in read-only mode by it, so it is a part of the protocol.
pub(crate) const READ_ONLY_ERROR: &str = "storage node is read-only mode";

/// The fields are ordered as in Go, since series are sorted by tenants first.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Tenant {
    pub account_id: u32,
    pub project_id: u32,
}

fn join(a: [u8; 4], b: [u8; 4]) -> [u8; Tenant::SIZE] {
    let ([a0, a1, a2, a3], [b0, b1, b2, b3]) = (a, b);
    [a0, a1, a2, a3, b0, b1, b2, b3]
}

fn split([a0, a1, a2, a3, b0, b1, b2, b3]: [u8; Tenant::SIZE]) -> ([u8; 4], [u8; 4]) {
    ([a0, a1, a2, a3], [b0, b1, b2, b3])
}

impl Tenant {
    /// The size of the marshaled tenant.
    pub const SIZE: usize = 8;

    /// Returns the account id and the project id.
    pub fn ids(self) -> (u32, u32) {
        (self.account_id, self.project_id)
    }

    pub fn token(self) -> TenantToken {
        TenantToken { account_id: self.account_id, project_id: self.project_id }
    }

    /// Returns the next tenant in the order of index entries.
    pub(crate) fn next(self) -> Option<Self> {
        match self.project_id.checked_add(1) {
            Some(project_id) => Some(Self { project_id, ..self }),
            None => Some(Self { account_id: self.account_id.checked_add(1)?, project_id: 0 }),
        }
    }

    #[inline]
    pub(crate) fn to_be_bytes(self) -> [u8; Self::SIZE] {
        join(self.account_id.to_be_bytes(), self.project_id.to_be_bytes())
    }

    #[inline]
    pub(crate) fn to_ne_bytes(self) -> [u8; Self::SIZE] {
        join(self.account_id.to_ne_bytes(), self.project_id.to_ne_bytes())
    }

    #[inline]
    pub(crate) fn from_be_bytes(b: [u8; Self::SIZE]) -> Self {
        let (account_id, project_id) = split(b);
        Self { account_id: u32::from_be_bytes(account_id), project_id: u32::from_be_bytes(project_id) }
    }

    #[inline]
    pub(crate) fn from_ne_bytes(b: [u8; Self::SIZE]) -> Self {
        let (account_id, project_id) = split(b);
        Self { account_id: u32::from_ne_bytes(account_id), project_id: u32::from_ne_bytes(project_id) }
    }

    /// Splits a marshaled metric name into the tenant and the rest.
    #[inline]
    pub fn split_name(src: &[u8]) -> Result<(Self, &[u8])> {
        let Some((tenant, tail)) = src.split_first_chunk() else {
            bail!("too short src: {} bytes; must be at least 8 bytes", src.len());
        };
        Ok((Self::from_be_bytes(*tenant), tail))
    }

    /// Splits a raw metric name into the tenant and the rest.
    pub fn split_raw_name(src: &[u8]) -> Result<(Self, &[u8])> {
        for (name, src) in [("accountID", src), ("projectID", src.get(4..).unwrap_or_default())] {
            ensure!(
                src.len() >= 4,
                "not enough data for decoding {name}; got {} bytes; {src:X?}; want at least 4 bytes",
                src.len()
            );
        }
        Self::split_name(src)
    }

    /// The prefix of user-readable tag filters.
    pub(crate) fn filters_prefix(self) -> String {
        format!("AccountID={},ProjectID={},", self.account_id, self.project_id)
    }
}

impl From<TenantToken> for Tenant {
    fn from(tt: TenantToken) -> Self {
        Self { account_id: tt.account_id, project_id: tt.project_id }
    }
}

/// The prefix of a user-readable metric name.
impl std::fmt::Display for Tenant {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "AccountID={}, ProjectID={}, ", self.account_id, self.project_id)
    }
}

/// Metric ids by tenant.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TenantSets(pub HashMap<Tenant, Set>);

impl TenantSets {
    pub(crate) fn add(&mut self, tenant: Tenant, metric_id: u64) {
        self.0.entry(tenant).or_default().add(metric_id);
    }

    pub(crate) fn union(&mut self, src: &Self) {
        for (&tenant, metric_ids) in &src.0 {
            self.0.entry(tenant).or_default().union(metric_ids);
        }
    }

    /// Appends the sets to `dst` in the format of Go's `byTenant`.
    pub(crate) fn marshal(&self, dst: &mut Vec<u8>) {
        encoding::marshal_uint64(dst, self.0.len() as u64);
        for (tenant, metric_ids) in &self.0 {
            dst.extend_from_slice(&tenant.to_be_bytes());
            encoding::marshal_uint64(dst, metric_ids.len() as u64);
            metric_ids.for_each(|ids| {
                ids.iter().for_each(|&id| encoding::marshal_uint64(dst, id));
                true
            });
        }
    }

    pub(crate) fn unmarshal(src: &[u8]) -> Result<(Self, &[u8])> {
        let Some((tenants_count, mut src)) = src.split_first_chunk() else {
            bail!("broken hm.byTenant header; got {} bytes; want 8 bytes", src.len());
        };
        let mut sets = HashMap::new();
        for _ in 0..u64::from_be_bytes(*tenants_count) {
            let Some((header, tail)) = src.split_first_chunk::<16>() else {
                bail!("broken accountID:projectID prefix; got {} bytes; want 16 bytes", src.len());
            };
            let (tenant, _) = Tenant::split_name(header)?;
            let ids_count = encoding::unmarshal_uint64(&header[Tenant::SIZE..]);
            let size = usize::try_from(ids_count).ok().and_then(|n| n.checked_mul(8));
            let Some((ids, tail)) = size.and_then(|size| tail.split_at_checked(size)) else {
                bail!("broken accountID:projectID entry; got {} bytes; want {ids_count} metric ids", tail.len());
            };
            let mut metric_ids = Set::default();
            ids.as_chunks().0.iter().for_each(|id| metric_ids.add(u64::from_be_bytes(*id)));
            sets.insert(tenant, metric_ids);
            src = tail;
        }
        Ok((Self(sets), src))
    }
}
