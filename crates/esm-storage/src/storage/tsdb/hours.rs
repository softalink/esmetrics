//! Sets of metric ids, which speed up registration of series in the per-day index.
use std::path::Path;
use std::sync::Arc;

use anyhow::Result;
use esm_encoding::encoding;
use esm_fs::fs;
use esm_runtime::{errorf, infof, panicf};
use esm_util::uint64set::Set;

use super::{SECS_PER_DAY, Storage};
use crate::storage::filenames::NEXT_DAY_METRIC_IDS_FILENAME;
use crate::storage::table::Table;
use crate::storage::time::{MSEC_PER_DAY, MSEC_PER_HOUR, is_first_hour_of_day};
use crate::tenant::TenantSets;

/// Metric ids seen during an hour. They are registered in the per-day index.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HourMetricIds {
    pub metric_ids: Set,
    /// The same ids by tenant.
    pub by_tenant: TenantSets,
    /// The number of hours since the Unix epoch.
    pub hour: u64,
    /// The id of the index for the partition with the hour.
    pub idb_id: u64,
}

/// Metric ids to be added to [`HourMetricIds`].
#[derive(Default)]
pub(super) struct PendingHourEntries {
    pub(super) metric_ids: Set,
    /// The same ids by tenant.
    pub(super) by_tenant: TenantSets,
}

/// Metric ids registered in the per-day index for the day after `date`.
///
/// They are used for improving the performance of data ingestion during the last hour of the day,
/// when the index is pre-filled with entries for the next day.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct NextDayMetricIds {
    /// The id of the index for the partition with the next day (`date+1`).
    ///
    /// It is cached here in order to avoid getting it for every batch of ingested rows.
    pub idb_id: u64,
    /// Usually this is the current date.
    pub date: u64,
    pub metric_ids: Set,
}

fn next_day_idb_id(tb: &Table, date: u64) -> u64 {
    tb.must_get_partition((date as i64 + 1) * MSEC_PER_DAY).idb().id()
}

/// Loads the set stored in the file for the given key, which is either an hour or a date.
///
/// The data after the set is read by `unmarshal_tail`.
fn must_load_metric_ids<T>(
    path: &Path,
    key_name: &str,
    key: u64,
    unmarshal_tail: impl FnOnce(&[u8]) -> Result<(T, &[u8])>,
) -> Option<(Set, T)> {
    if !fs::is_path_exist(path) {
        return None;
    }
    let src = std::fs::read(path).unwrap_or_else(|e| panicf!("FATAL: cannot read {}: {e}", path.display()));
    let path = path.display();
    let Some((stored_key, metric_ids)) = src.split_first_chunk().filter(|_| src.len() >= 16) else {
        errorf!("discarding {}, since it has broken header; got {} bytes; want 16 bytes", path, src.len());
        return None;
    };
    let stored_key = u64::from_be_bytes(*stored_key);
    if stored_key != key {
        infof!("discarding {}, since it contains outdated {}; got {}; want {}", path, key_name, stored_key, key);
        return None;
    }
    let (metric_ids, tail) = Set::unmarshal(metric_ids)
        .inspect_err(|e| infof!("discarding {} because cannot load uint64set: {:#}", path, e))
        .ok()?;
    match unmarshal_tail(tail) {
        Ok((value, [])) => Some((metric_ids, value)),
        Ok((_, tail)) => {
            infof!("discarding {} because non-empty tail left; len(tail)={}", path, tail.len());
            None
        }
        Err(e) => {
            errorf!("discarding {}, since it has {:#}", path, e);
            None
        }
    }
}

fn must_save_metric_ids(path: &Path, key: u64, metric_ids: &Set, marshal_tail: impl FnOnce(&mut Vec<u8>)) {
    let mut dst = Vec::with_capacity(metric_ids.len() * 8 + 16);
    encoding::marshal_uint64(&mut dst, key);
    metric_ids.marshal(&mut dst);
    marshal_tail(&mut dst);
    fs::must_write_sync(path, &dst);
}

impl HourMetricIds {
    pub(super) fn must_load(tb: &Table, hour: u64, path: &Path) -> Self {
        let idb_id = tb.must_get_partition(hour as i64 * MSEC_PER_HOUR).idb().id();
        let (metric_ids, by_tenant) =
            must_load_metric_ids(path, "hour", hour, TenantSets::unmarshal).unwrap_or_default();
        Self { metric_ids, by_tenant, hour, idb_id }
    }

    pub(super) fn must_save(&self, path: &Path) {
        must_save_metric_ids(path, self.hour, &self.metric_ids, |dst| self.by_tenant.marshal(dst));
    }
}

impl NextDayMetricIds {
    pub(super) fn must_load(tb: &Table, timestamp: u64, cache_path: &Path) -> Self {
        let mut date = timestamp / SECS_PER_DAY;
        if is_first_hour_of_day(timestamp) {
            // If this is the first hour of the day, allow to load the metric ids collected during the last hour
            // of the day before to speed up data ingestion.
            date -= 1;
        }
        let path = cache_path.join(NEXT_DAY_METRIC_IDS_FILENAME);
        let (metric_ids, ()) = must_load_metric_ids(&path, "date", date, |tail| Ok(((), tail))).unwrap_or_default();
        Self { idb_id: next_day_idb_id(tb, date), date, metric_ids }
    }

    pub(super) fn must_save(&self, cache_path: &Path) {
        must_save_metric_ids(&cache_path.join(NEXT_DAY_METRIC_IDS_FILENAME), self.date, &self.metric_ids, |_| ());
    }
}

impl Storage {
    /// Moves pending metric ids to the set for the current `hour`.
    #[doc(hidden)]
    pub fn update_curr_hour_metric_ids(&self, hour: u64) {
        // Keep the lock until the new set is stored, since ids are added to the pending ones only if they belong to
        // the hour of the current set.
        let mut pending = self.pending_hour_entries.lock();
        let hm = Arc::clone(&self.curr_hour_metric_ids.read());
        let new = std::mem::take(&mut *pending);
        if new.metric_ids.is_empty() && hm.hour == hour {
            // Fast path: nothing to update.
            return;
        }

        let hm_new = if hm.hour == hour {
            let mut hm = HourMetricIds::clone(&hm);
            hm.metric_ids.union_may_own(new.metric_ids);
            hm.by_tenant.union(&new.by_tenant);
            hm
        } else {
            // Do not add pending ids from the previous hour to the current hour on the next day,
            // since this may result in missing registration of the ids in the per-day index.
            // See https://github.com/VictoriaMetrics/VictoriaMetrics/issues/3309
            let PendingHourEntries { metric_ids, by_tenant } =
                if hour.is_multiple_of(24) { PendingHourEntries::default() } else { new };
            let idb_id = self.tb.must_get_partition(hour as i64 * MSEC_PER_HOUR).idb().id();
            HourMetricIds { metric_ids, by_tenant, hour, idb_id }
        };
        *self.curr_hour_metric_ids.write() = Arc::new(hm_new);
        if hm.hour != hour {
            *self.prev_hour_metric_ids.write() = hm;
        }
    }

    /// Moves pending metric ids to the set for the day after `timestamp`, which is in seconds.
    ///
    /// The set is reset if it belongs to another day. The only exception is the first hour of the next day, when
    /// it is neither updated nor reset. It is used instead of the ids for the current hour during this time.
    pub(super) fn update_next_day_metric_ids(&self, timestamp: u64) {
        let date = timestamp / SECS_PER_DAY;
        let idb_id = next_day_idb_id(&self.tb, date);
        // Keep the lock until the new set is stored, as in `update_curr_hour_metric_ids`.
        let mut pending = self.pending_next_day_metric_ids.lock();
        let e = Arc::clone(&self.next_day_metric_ids.read());
        let mut metric_ids = std::mem::take(&mut *pending);

        if e.date + 1 == date && is_first_hour_of_day(timestamp) {
            // Ingestion relies on the sets for the current and the previous hour to decide whether the per-day index
            // entries have already been created. At exactly 00:00 UTC (and some time after it) the first one is empty
            // and the second one cannot be used, because it contains ids for the previous day.
            return;
        }
        // Indexes aren't compared because different indexes imply different dates.
        if metric_ids.is_empty() && e.date == date {
            // Fast path: nothing to update.
            return;
        }
        if e.date == date {
            metric_ids.union(&e.metric_ids);
        } else {
            // Do not add pending ids from the previous day to the current day,
            // since this may result in missing registration of the ids in the per-day index.
            // See https://github.com/VictoriaMetrics/VictoriaMetrics/issues/3309
            metric_ids = Set::default();
        }
        *self.next_day_metric_ids.write() = Arc::new(NextDayMetricIds { idb_id, date, metric_ids });
    }

    #[doc(hidden)]
    pub fn curr_hour_metric_ids(&self) -> Arc<HourMetricIds> {
        Arc::clone(&self.curr_hour_metric_ids.read())
    }

    #[doc(hidden)]
    pub fn next_day_metric_ids(&self) -> Arc<NextDayMetricIds> {
        Arc::clone(&self.next_day_metric_ids.read())
    }

    #[doc(hidden)]
    pub fn pending_next_day_metric_ids_len(&self) -> usize {
        self.pending_next_day_metric_ids.lock().len()
    }
}
