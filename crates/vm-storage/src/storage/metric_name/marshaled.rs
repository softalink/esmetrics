//! Access to marshaled metric names without unmarshaling them.
use anyhow::{Result, ensure};

use crate::storage::index_key::TAG_SEPARATOR_CHAR;
use crate::tenant::Tenant;

/// A view of the metric name marshaled by [`MetricName::marshal`](super::MetricName::marshal).
///
/// All the strings in it are escaped. Different strings are different when escaped, so they may be compared as is.
#[derive(Clone, Copy, Debug)]
pub struct MarshaledMetricName<'a> {
    pub tenant: Tenant,
    /// The escaped metric group with the trailing tag separator.
    pub group: &'a [u8],
    tags: &'a [u8],
}

/// A tag from [`MarshaledMetricName`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MarshaledTag<'a> {
    /// The escaped key and value with tag separators, i.e. the output of [`Tag::marshal`](super::Tag::marshal).
    pub raw: &'a [u8],
    key_len: usize,
}

impl<'a> MarshaledTag<'a> {
    /// The escaped key.
    #[inline]
    pub fn key(&self) -> &'a [u8] {
        &self.raw[..self.key_len]
    }

    /// The escaped value.
    #[inline]
    pub fn value(&self) -> &'a [u8] {
        &self.raw[self.key_len + 1..self.raw.len() - 1]
    }
}

#[inline]
fn find_separator(src: &[u8]) -> Option<usize> {
    src.iter().position(|&ch| ch == TAG_SEPARATOR_CHAR)
}

/// Splits `src` into a marshaled tag and the rest of `src`.
#[inline]
pub(in crate::storage) fn split_tag(src: &[u8]) -> Option<(MarshaledTag<'_>, &[u8])> {
    let key_len = find_separator(src)?;
    let value_len = find_separator(&src[key_len + 1..])?;
    let (raw, tail) = src.split_at(key_len + value_len + 2);
    Some((MarshaledTag { raw, key_len }, tail))
}

impl<'a> MarshaledMetricName<'a> {
    pub fn new(src: &'a [u8]) -> Result<Self> {
        let (tenant, src) = Tenant::split_name(src)?;
        let separators = src.iter().filter(|&&ch| ch == TAG_SEPARATOR_CHAR).count();
        // The group and every key and value end with a separator.
        ensure!(src.last() == Some(&TAG_SEPARATOR_CHAR) && separators % 2 == 1, "unexpected end of the metric name");
        let (group, tags) = src.split_at(find_separator(src).map_or(0, |n| n + 1));
        Ok(Self { tenant, group, tags })
    }

    pub fn tags(&self) -> impl Iterator<Item = MarshaledTag<'a>> + use<'a> {
        let mut src = self.tags;
        std::iter::from_fn(move || {
            let (tag, tail) = split_tag(src)?;
            src = tail;
            Some(tag)
        })
    }
}
