//! The tenant of a series in the cluster version. It has the same functions as `tenant.rs` of `vm-storage`.
use anyhow::{Result, ensure};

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

    /// Appends the marshaled tenant to `dst`. Raw metric names start with it.
    pub fn marshal(&self, dst: &mut Vec<u8>) {
        dst.extend_from_slice(&self.to_be_bytes());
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
    pub(crate) fn split_name(src: &[u8]) -> Result<(Self, &[u8])> {
        let Some((tenant, tail)) = src.split_first_chunk() else {
            anyhow::bail!("too short src: {} bytes; must be at least 8 bytes", src.len());
        };
        Ok((Self::from_be_bytes(*tenant), tail))
    }

    /// Splits a raw metric name into the tenant and the rest.
    pub(crate) fn split_raw_name(src: &[u8]) -> Result<(Self, &[u8])> {
        for (name, src) in [("accountID", src), ("projectID", src.get(4..).unwrap_or_default())] {
            ensure!(
                src.len() >= 4,
                "not enough data for decoding {name}; got {} bytes; {src:X?}; want at least 4 bytes",
                src.len()
            );
        }
        Self::split_name(src)
    }
}

/// The prefix of a user-readable metric name.
impl std::fmt::Display for Tenant {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "AccountID={}, ProjectID={}, ", self.account_id, self.project_id)
    }
}
