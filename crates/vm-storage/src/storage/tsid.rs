//! The unique id of a time series.
use anyhow::{Result, bail};

use super::heap::MinHeap;
use crate::tenant::Tenant;

/// The size of a marshaled [`Tsid`].
pub const MARSHALED_TSID_SIZE: usize = Tenant::SIZE + 24;

/// The unique id of a time series. Blocks are sorted by it; the order of the fields defines the order of ids.
///
/// All the fields except of `metric_id` are optional. They exist solely for better grouping of related metrics.
/// It is OK if their meaning differs from their naming.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Tsid {
    pub tenant: Tenant,
    /// The id of the metric group, i.e. of all the metrics with the same name.
    pub metric_group_id: u64,
    /// The id of an individual job (aka service).
    pub job_id: u32,
    /// The id of an instance (aka process).
    pub instance_id: u32,
    /// The unique id of the metric (time series). All the other fields may be obtained by it.
    pub metric_id: u64,
}

impl Tsid {
    /// Appends marshaled `self` to `dst`.
    #[inline]
    pub fn marshal(&self, dst: &mut Vec<u8>) {
        dst.extend_from_slice(&self.to_bytes());
    }

    #[inline]
    pub(super) fn to_bytes(self) -> [u8; MARSHALED_TSID_SIZE] {
        let mut b = [0; MARSHALED_TSID_SIZE];
        let (tenant, ids) = b.split_at_mut(Tenant::SIZE);
        tenant.copy_from_slice(&self.tenant.to_be_bytes());
        ids[..8].copy_from_slice(&self.metric_group_id.to_be_bytes());
        ids[8..12].copy_from_slice(&self.job_id.to_be_bytes());
        ids[12..16].copy_from_slice(&self.instance_id.to_be_bytes());
        ids[16..].copy_from_slice(&self.metric_id.to_be_bytes());
        b
    }

    #[inline]
    pub(super) fn from_bytes(b: &[u8; MARSHALED_TSID_SIZE]) -> Self {
        let mut tenant = [0; Tenant::SIZE];
        let mut ids = [0; 24];
        tenant.copy_from_slice(&b[..Tenant::SIZE]);
        ids.copy_from_slice(&b[Tenant::SIZE..]);
        let [a0, a1, a2, a3, a4, a5, a6, a7, j0, j1, j2, j3, i0, i1, i2, i3, m0, m1, m2, m3, m4, m5, m6, m7] = ids;
        Self {
            tenant: Tenant::from_be_bytes(tenant),
            metric_group_id: u64::from_be_bytes([a0, a1, a2, a3, a4, a5, a6, a7]),
            job_id: u32::from_be_bytes([j0, j1, j2, j3]),
            instance_id: u32::from_be_bytes([i0, i1, i2, i3]),
            metric_id: u64::from_be_bytes([m0, m1, m2, m3, m4, m5, m6, m7]),
        }
    }

    /// Unmarshals an id from `src` and returns it with the rest of `src`.
    pub fn unmarshal(src: &[u8]) -> Result<(Self, &[u8])> {
        match src.split_first_chunk() {
            Some((b, tail)) => Ok((Self::from_bytes(b), tail)),
            None => bail!("too short src; got {} bytes; want {MARSHALED_TSID_SIZE} bytes", src.len()),
        }
    }
}

/// Merges sorted lists of ids into a sorted list without duplicates.
pub fn merge_sorted_tsids(tsidss: &[&[Tsid]]) -> Vec<Tsid> {
    let mut all: Vec<Tsid> = Vec::with_capacity(tsidss.iter().map(|tsids| tsids.len()).sum());
    let mut h = MinHeap::new(tsidss.iter().filter_map(|tsids| tsids.split_first().map(|(&k, tail)| (k, tail))));
    while let Some((&tsid, &tail)) = h.peek() {
        if all.last() != Some(&tsid) {
            all.push(tsid);
        }
        match tail.split_first() {
            Some((&next, tail)) => h.replace_top(next, tail),
            None => h.pop(),
        }
    }
    all
}

#[cfg(test)]
pub(super) mod tests;
