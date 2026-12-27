//! The tenant of a series in the single-node server, which has no tenants. It takes no space in memory and on disk.
//!
//! This is the only file which differs between `vm-storage` and `vm-storage-cluster`. The latter compiles all the other
//! files of this crate with its own `tenant.rs`, so both must provide the same functions.
use anyhow::Result;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Tenant {}

impl Tenant {
    /// The size of the marshaled tenant.
    pub const SIZE: usize = 0;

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
    pub(crate) fn split_name(src: &[u8]) -> Result<(Self, &[u8])> {
        Ok((Self {}, src))
    }

    /// Splits a raw metric name into the tenant and the rest.
    #[inline]
    pub(crate) fn split_raw_name(src: &[u8]) -> Result<(Self, &[u8])> {
        Ok((Self {}, src))
    }
}

/// The prefix of a user-readable metric name.
impl std::fmt::Display for Tenant {
    fn fmt(&self, _: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        Ok(())
    }
}

const _: () = assert!(size_of::<crate::storage::tsid::Tsid>() == 24, "the tenant must take no space");
