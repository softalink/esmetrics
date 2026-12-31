//! The state and configuration shared by all the indexes of a storage.
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use anyhow::{Result, bail};
use esm_cache::workingsetcache;
use esm_util::fasttime;
use parking_lot::Mutex;

use crate::storage::tsid::{MARSHALED_TSID_SIZE, Tsid};
use crate::tenant::Tenant;

/// The number of metric ids matching the filters of label names and label values requests, up to which
/// the labels are obtained from the names of the found series instead of scanning the inverted index.
const MAX_METRIC_IDS_FOR_DIRECT_LABELS_LOOKUP: usize = 100_000;

/// The state and configuration of the storage, which is shared by all its indexes.
pub struct IndexDbEnv {
    /// Whether to register series in the global index instead of per-day indexes.
    pub disable_per_day_index: bool,
    /// The minimum timestamp in milliseconds when composite index entries are available.
    pub min_timestamp_for_composite_index: i64,
    /// Background merges are suspended while it is set.
    pub is_read_only: Arc<AtomicBool>,
    /// MetricID -> TSID cache. The storage loads, saves and stops it.
    pub metric_id_cache: workingsetcache::Cache,
    /// MetricID -> MetricName cache. The storage loads, saves and stops it.
    pub metric_name_cache: workingsetcache::Cache,
    pub(super) max_metric_ids_for_direct_labels_lookup: usize,
    missing_metric_ids: Mutex<MissingMetricIds>,
}

/// Maps ids to the deadline in unix timestamp seconds after which all the indexdb entries for them must be deleted.
#[derive(Default)]
struct MissingMetricIds {
    deadlines: HashMap<u64, u64>,
    reset_deadline: u64,
}

impl IndexDbEnv {
    pub fn new(
        disable_per_day_index: bool,
        min_timestamp_for_composite_index: i64,
        is_read_only: Arc<AtomicBool>,
        metric_id_cache: workingsetcache::Cache,
        metric_name_cache: workingsetcache::Cache,
    ) -> Self {
        Self {
            disable_per_day_index,
            min_timestamp_for_composite_index,
            is_read_only,
            metric_id_cache,
            metric_name_cache,
            max_metric_ids_for_direct_labels_lookup: MAX_METRIC_IDS_FOR_DIRECT_LABELS_LOOKUP,
            missing_metric_ids: Mutex::default(),
        }
    }

    /// Returns the cached id. The caller must check whether `metric_id` is deleted. `buf` is overwritten.
    pub fn get_tsid_by_metric_id_from_cache(&self, buf: &mut Vec<u8>, metric_id: u64) -> Result<Option<Tsid>> {
        buf.clear();
        self.metric_id_cache.get(buf, &metric_id.to_ne_bytes());
        if buf.is_empty() {
            return Ok(None);
        }
        let Some(tsid) = unmarshal_cached_tsid(buf) else {
            bail!(
                "corrupted MetricID->TSID cache: unexpected size for metricID={metric_id} value; got {} bytes; want {MARSHALED_TSID_SIZE} bytes",
                buf.len()
            );
        };
        Ok(Some(tsid))
    }

    pub fn put_tsid_by_metric_id_to_cache(&self, tsid: &Tsid) {
        self.metric_id_cache.set(&tsid.metric_id.to_ne_bytes(), &marshal_cached_tsid(tsid));
    }

    /// Appends the cached marshaled name to `dst`. Returns false if it is missing.
    ///
    /// The caller must check whether `metric_id` is deleted.
    pub fn get_metric_name_by_metric_id_from_cache(&self, dst: &mut Vec<u8>, metric_id: u64) -> bool {
        let n = dst.len();
        self.metric_name_cache.get(dst, &metric_id.to_ne_bytes());
        dst.len() > n
    }

    pub fn put_metric_name_by_metric_id_to_cache(&self, metric_id: u64, metric_name: &[u8]) {
        self.metric_name_cache.set(&metric_id.to_ne_bytes(), metric_name);
    }

    /// Returns true if `metric_id` was registered as missing for more than 60s.
    ///
    /// This function is called when the index has no TSID or metric name for `metric_id`.
    /// There are the following expected cases when this may happen:
    ///
    /// 1. The entry isn't visible for search yet. The solution is to wait for some time and try the search again.
    ///    It is OK if newly registered time series isn't visible for search during some time.
    ///    See <https://github.com/VictoriaMetrics/VictoriaMetrics/issues/5959>
    /// 2. The entry doesn't exist in the indexdb. This is possible after unclean shutdown or after restoring
    ///    of indexdb from a snapshot. In this case the metric id must be deleted, so new metric id is registered
    ///    again when new sample for the given metric is ingested next time.
    pub fn was_metric_id_missing_before(&self, metric_id: u64) -> bool {
        let ct = fasttime::unix_timestamp();
        let mut missing = self.missing_metric_ids.lock();
        if ct > missing.reset_deadline {
            missing.deadlines = HashMap::new();
            missing.reset_deadline = ct + 2 * 60;
        }
        ct > *missing.deadlines.entry(metric_id).or_insert(ct + 60)
    }
}

/// The cache is stored to disk, so use the same layout as Go, which stores the memory of the struct.
fn marshal_cached_tsid(tsid: &Tsid) -> [u8; MARSHALED_TSID_SIZE] {
    let mut b = [0; MARSHALED_TSID_SIZE];
    let (tenant, ids) = b.split_at_mut(Tenant::SIZE);
    tenant.copy_from_slice(&tsid.tenant.to_ne_bytes());
    ids[..8].copy_from_slice(&tsid.metric_group_id.to_ne_bytes());
    ids[8..12].copy_from_slice(&tsid.job_id.to_ne_bytes());
    ids[12..16].copy_from_slice(&tsid.instance_id.to_ne_bytes());
    ids[16..].copy_from_slice(&tsid.metric_id.to_ne_bytes());
    b
}

fn unmarshal_cached_tsid(b: &[u8]) -> Option<Tsid> {
    let (tenant, b) = b.split_first_chunk()?;
    let (metric_group_id, b) = b.split_first_chunk()?;
    let (job_id, b) = b.split_first_chunk()?;
    let (instance_id, b) = b.split_first_chunk()?;
    Some(Tsid {
        tenant: Tenant::from_ne_bytes(*tenant),
        metric_group_id: u64::from_ne_bytes(*metric_group_id),
        job_id: u32::from_ne_bytes(*job_id),
        instance_id: u32::from_ne_bytes(*instance_id),
        metric_id: u64::from_ne_bytes(b.try_into().ok()?),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cached_tsid_has_go_layout() {
        let tsid = Tsid { tenant: Default::default(), metric_group_id: 1, job_id: 2, instance_id: 3, metric_id: 4 };
        let b = marshal_cached_tsid(&tsid);
        #[cfg(target_endian = "little")]
        assert_eq!(b[Tenant::SIZE..], [1, 0, 0, 0, 0, 0, 0, 0, 2, 0, 0, 0, 3, 0, 0, 0, 4, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(unmarshal_cached_tsid(&b), Some(tsid));
        assert_eq!(unmarshal_cached_tsid(&b[1..]), None);
    }
}
