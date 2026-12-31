//! The tenant of a series in the single-node server, which has no tenants. It takes no space in memory and on disk.
//!
//! This is the only file which differs between `esm-storage` and `esm-storage-cluster`. The latter compiles all the other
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

/// The shared tests build the expected strings and sizes from the tenant. These ones check the literal formats of the
/// single-node version.
#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::SearchQuery;
    use crate::storage::block_header::BlockHeader;
    use crate::storage::index_key::{NS_PREFIX_TAG_TO_METRIC_IDS, marshal_common_prefix};
    use crate::storage::metric_name::marshal_metric_name_raw;
    use crate::storage::tsid::Tsid;
    use crate::testutil::{metric_name, tag_filters};

    #[test]
    fn user_readable_formats() {
        let mn = metric_name("abc", &[("foo", "bar"), ("baz", "123")]);
        assert_eq!(mn.to_string(), r#"abc{baz="123",foo="bar"}"#);

        let tfs = tag_filters(&[("", "abc", false, false), ("foo", "b.*", true, true)]);
        assert_eq!(tfs.to_string(), r#"{__name__="abc",foo!~"b.*"}"#);

        let sq = SearchQuery::new(Tenant {}, 0, 1000, Vec::new(), 0);
        assert_eq!(
            sq.to_string(),
            "accountID=0, projectID=0, filters=[], timeRange=[1970-01-01T00:00:00Z..1970-01-01T00:00:01Z]"
        );
        assert_eq!(sq.max_metrics, 2_000_000_000);
    }

    #[test]
    fn marshaled_formats() {
        let mut b = Vec::new();
        Tsid { metric_group_id: 1, job_id: 2, instance_id: 3, metric_id: 4, tenant: Tenant {} }.marshal(&mut b);
        assert_eq!(b, [0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 2, 0, 0, 0, 3, 0, 0, 0, 0, 0, 0, 0, 4]);

        b.clear();
        BlockHeader::default().marshal(&mut b);
        assert_eq!(b.len(), 81);

        b.clear();
        metric_name("abc", &[("foo", "bar")]).marshal(&mut b);
        assert_eq!(b, b"abc\x01foo\x01bar\x01");

        b.clear();
        marshal_metric_name_raw(&mut b, Tenant {}, [(&b"__name__"[..], &b"abc"[..]), (b"foo", b"bar")]);
        assert_eq!(b, b"\0\0\0\x03abc\0\x03foo\0\x03bar");

        b.clear();
        marshal_common_prefix(&mut b, NS_PREFIX_TAG_TO_METRIC_IDS, Tenant {});
        assert_eq!(b, [1]);

        b.clear();
        TenantSets::default().marshal(&mut b);
        assert!(b.is_empty());
    }
}
