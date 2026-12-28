//! The tenant of a series in the single-node server, which has no tenants. It takes no space in memory and on disk.
//!
//! This is the only file which differs between `vm-storage` and `vm-storage-cluster`. The latter compiles all the other
//! files of this crate with its own `tenant.rs`, so both must provide the same items.
use anyhow::Result;

use crate::storage::TenantToken;

/// The limit on the number of series used by queries without a limit.
pub(crate) const DEFAULT_MAX_METRICS: usize = 2_000_000_000;

/// The text of `ReadOnlyError`.
pub(crate) const READ_ONLY_ERROR: &str =
    "the storage is in read-only mode; check -storage.minFreeDiskSpaceBytes command-line flag value";

/// The only tenant.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Tenant {}

impl Tenant {
    /// The size of the marshaled tenant.
    pub const SIZE: usize = 0;

    /// Returns the account id and the project id.
    pub fn ids(self) -> (u32, u32) {
        (0, 0)
    }

    pub fn token(self) -> TenantToken {
        TenantToken::default()
    }

    /// Returns the next tenant in the order of index entries.
    pub(crate) fn next(self) -> Option<Self> {
        None
    }

    #[inline]
    pub(crate) fn to_be_bytes(self) -> [u8; Self::SIZE] {
        []
    }

    #[inline]
    pub(crate) fn to_ne_bytes(self) -> [u8; Self::SIZE] {
        []
    }

    #[inline]
    pub(crate) fn from_be_bytes([]: [u8; Self::SIZE]) -> Self {
        Self {}
    }

    #[inline]
    pub(crate) fn from_ne_bytes([]: [u8; Self::SIZE]) -> Self {
        Self {}
    }

    /// Splits a marshaled metric name into the tenant and the rest.
    #[inline]
    pub fn split_name(src: &[u8]) -> Result<(Self, &[u8])> {
        Ok((Self {}, src))
    }

    /// Splits a raw metric name into the tenant and the rest.
    #[inline]
    pub(crate) fn split_raw_name(src: &[u8]) -> Result<(Self, &[u8])> {
        Ok((Self {}, src))
    }

    /// The prefix of user-readable tag filters.
    pub(crate) fn filters_prefix(self) -> &'static str {
        ""
    }
}

/// The tenant in requests is ignored.
impl From<TenantToken> for Tenant {
    fn from(_: TenantToken) -> Self {
        Self {}
    }
}

/// The prefix of a user-readable metric name.
impl std::fmt::Display for Tenant {
    fn fmt(&self, _: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        Ok(())
    }
}

/// Metric ids by tenant. They aren't stored, since there is a single tenant.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TenantSets {}

impl TenantSets {
    #[inline]
    pub(crate) fn add(&mut self, _: Tenant, _: u64) {}

    pub(crate) fn union(&mut self, _: &Self) {}

    pub(crate) fn marshal(&self, _: &mut Vec<u8>) {}

    pub(crate) fn unmarshal(src: &[u8]) -> Result<(Self, &[u8])> {
        Ok((Self {}, src))
    }
}

const _: () = assert!(size_of::<crate::storage::tsid::Tsid>() == 24, "the tenant must take no space");
