//! The state shared by the samples of a block.
use std::sync::Arc;
use std::sync::atomic::Ordering;

use esm_util::fasttime;
use esm_util::uint64set::Set;

use super::prefill::NextMonth;
use crate::storage::index_db::{IndexDb, IndexSearch, PooledBuffers};
use crate::storage::metric_name::MetricName;
use crate::storage::metric_row::join_metric_name_raw;
use crate::storage::partition::PartitionIndex;
use crate::storage::quote::quote_bytes;
use crate::storage::table::PartitionRef;
use crate::storage::time::{MSEC_PER_DAY, MSEC_PER_HOUR, TimeRange, is_first_hour_of_day};
use crate::storage::tsdb::hours::{HourMetricIds, NextDayMetricIds};
use crate::storage::tsdb::{SECS_PER_DAY, Storage};
use crate::storage::tsid::Tsid;
use crate::storage::tsid_cache::Requests;
use crate::tenant::{Tenant, TenantSets};

/// The raw name of a metric.
#[derive(Clone, Copy)]
pub(super) struct Name<'a> {
    pub(super) labels: &'a [u8],
    pub(super) labels_hash: u64,
    pub(super) metric_group: &'a [u8],
}

/// Counters, which are propagated to the storage at the end of the block.
#[derive(Default)]
pub(super) struct Counts {
    pub(super) too_small_timestamp_rows: u64,
    pub(super) too_big_timestamp_rows: u64,
    pub(super) invalid_raw_metric_names: u64,
    pub(super) slow_row_inserts: u64,
    pub(super) slow_per_day_index_inserts: u64,
    pub(super) new_timeseries_created: u64,
    pub(super) timeseries_repopulated: u64,
    pub(super) timeseries_pre_created: u64,
}

/// An open partition with a search in its index.
pub(in crate::storage::tsdb) struct SearchedPartition {
    /// The suspended search. It must be declared before `ptw`, since it must be dropped before closing the partition.
    search: Option<PooledBuffers>,
    pub(in crate::storage::tsdb) ptw: PartitionRef,
}

impl SearchedPartition {
    pub(in crate::storage::tsdb) fn new(ptw: PartitionRef) -> Self {
        Self { search: None, ptw }
    }

    /// Calls `f` with the search among the series of `tenant`. The memory of the search is allocated only once.
    pub(in crate::storage::tsdb) fn with_search<R>(
        &mut self,
        tenant: Tenant,
        f: impl FnOnce(&mut IndexSearch<'_>) -> R,
    ) -> R {
        let mut is = self.ptw.idb().resume_search(tenant, self.search.take());
        let result = f(&mut is);
        self.search = Some(is.detach());
        result
    }
}

struct CurrentPartition {
    pt: SearchedPartition,
    tr: TimeRange,
    deleted_metric_ids: Arc<Set>,
}

/// The time of the last sample passed to the fast path.
pub(super) struct SampleTime {
    pub(super) timestamp: i64,
    pub(super) date: u64,
    pub(super) hour: u64,
    /// Whether the sample belongs to the hour of [`Batch::hm_curr`].
    pub(super) is_curr_hour: bool,
}

/// An entry to add to the per-day index.
pub(super) struct PendingDate {
    pub(super) date: u64,
    pub(super) tsid: Tsid,
    /// The end of the raw name in [`Batch::pending_names`]. It starts at the end of the previous name.
    pub(super) name_start: usize,
    pub(super) name_end: usize,
}

pub(super) struct Batch {
    pub(super) min_timestamp: i64,
    pub(super) max_timestamp: i64,
    pub(super) log_new_series: bool,

    pub(super) is_fast_path_allowed: bool,
    pub(super) time: SampleTime,
    pub(super) epoch: u32,
    pub(super) requests: Requests,

    partition: Option<CurrentPartition>,
    has_multiple_partitions: bool,

    pub(super) hm_curr: Arc<HourMetricIds>,
    pub(super) hm_prev: Arc<HourMetricIds>,
    pub(super) next_day: Arc<NextDayMetricIds>,
    /// The share of series to register for the next day. It linearly increases from 0 to 1 during the last hour
    /// of the day, and it is negative at other time.
    pub(super) next_day_share: f64,
    pub(super) current_hour: u64,
    pub(super) is_first_hour_of_day: bool,
    pub(super) next_month: Option<NextMonth>,

    pub(super) pending_hour_entries: Vec<u64>,
    /// The same ids by tenant.
    pending_hour_tenants: TenantSets,
    pub(super) pending_next_day_metric_ids: Vec<u64>,
    pub(super) pending_dates: Vec<PendingDate>,
    pub(super) pending_names: Vec<u8>,
    /// The date and the metric id passed to the last `update_per_date_data` call.
    pub(super) last_date_metric_id: (u64, u64),
    /// The id of the last created series. It is registered in the per-day index for the date of the last sample.
    pub(super) last_created_metric_id: u64,

    pub(super) counts: Counts,
    /// Only the first error is logged, since it has no sense in logging all errors.
    pub(super) first_warn: Option<String>,

    /// The name parsed by the last [`Self::parse_name`] call.
    pub(super) mn: MetricName,
    /// Marshaled `mn`.
    pub(super) metric_name: Vec<u8>,
    raw_name: Vec<u8>,
}

impl SampleTime {
    /// No series is registered for this time.
    const UNKNOWN: Self = Self { timestamp: 0, date: u64::MAX, hour: u64::MAX, is_curr_hour: false };
}

impl Batch {
    pub(super) fn new(s: &Storage) -> Self {
        let now = fasttime::unix_timestamp();
        let (min_timestamp, max_timestamp) = s.tb.get_min_max_ingestion_timestamps();
        // The previous hour must be loaded first as in Go.
        let hm_prev = Arc::clone(&s.prev_hour_metric_ids.read());
        let hm_curr = Arc::clone(&s.curr_hour_metric_ids.read());
        Self {
            min_timestamp,
            max_timestamp,
            log_new_series: s.is_new_series_logging_enabled(),
            // The fast path doesn't support cardinality limiters and the global index.
            is_fast_path_allowed: s.hourly_series_limiter.is_none()
                && s.daily_series_limiter.is_none()
                && !s.disable_per_day_index,
            time: SampleTime::UNKNOWN,
            epoch: s.tsid_cache.epoch(),
            requests: Requests::default(),
            partition: None,
            has_multiple_partitions: false,
            hm_curr,
            hm_prev,
            next_day: Arc::clone(&s.next_day_metric_ids.read()),
            next_day_share: (now % SECS_PER_DAY) as f64 / 3600.0 - 23.0,
            current_hour: now / 3600,
            is_first_hour_of_day: is_first_hour_of_day(now),
            next_month: NextMonth::new(s, now as i64),
            pending_hour_entries: Vec::new(),
            pending_hour_tenants: TenantSets::default(),
            pending_next_day_metric_ids: Vec::new(),
            pending_dates: Vec::new(),
            pending_names: Vec::new(),
            last_date_metric_id: (0, 0),
            last_created_metric_id: 0,
            counts: Counts::default(),
            first_warn: None,
            mn: MetricName::default(),
            metric_name: Vec::new(),
            raw_name: Vec::new(),
        }
    }

    /// Sets the time for the fast path. Returns false if samples with this timestamp need the slow path.
    #[inline(never)]
    pub(super) fn set_time(&mut self, timestamp: i64) -> bool {
        let is_current_partition = self.partition.as_ref().is_some_and(|p| p.tr.contains(timestamp));
        if !is_current_partition || timestamp < self.min_timestamp || timestamp > self.max_timestamp {
            return false;
        }
        let hour = timestamp as u64 / MSEC_PER_HOUR as u64;
        if self.is_next_day_prefill_needed(hour) || self.next_month.as_ref().is_some_and(|m| m.tr.contains(timestamp)) {
            return false;
        }
        let date = timestamp as u64 / MSEC_PER_DAY as u64;
        self.time = SampleTime { timestamp, date, hour, is_curr_hour: hour == self.hm_curr.hour };
        true
    }

    /// Switches to the partition for `timestamp`.
    pub(super) fn set_partition(&mut self, s: &Storage, timestamp: i64) {
        if self.partition.as_ref().is_some_and(|p| p.tr.contains(timestamp)) {
            return;
        }
        self.has_multiple_partitions = self.partition.is_some();
        let ptw = s.tb.must_get_partition(timestamp);
        self.partition = Some(CurrentPartition {
            tr: ptw.pt().time_range(),
            deleted_metric_ids: ptw.idb().deleted_metric_ids(),
            pt: SearchedPartition::new(ptw),
        });
        // The time is valid only for the previous partition.
        self.time = SampleTime::UNKNOWN;
    }

    /// Returns the partition if all the samples belong to it.
    pub(super) fn single_partition(&self) -> Option<&PartitionRef> {
        self.partition.as_ref().filter(|_| !self.has_multiple_partitions).map(|p| &p.pt.ptw)
    }

    fn partition(&self) -> &CurrentPartition {
        self.partition.as_ref().expect("BUG: set_partition must be called before")
    }

    /// Returns the index of the current partition.
    pub(super) fn idb(&self) -> &IndexDb {
        self.partition().pt.ptw.idb()
    }

    /// Returns true if the series is deleted from the current partition.
    #[inline]
    pub(super) fn is_deleted(&self, metric_id: u64) -> bool {
        self.partition.as_ref().is_some_and(|p| !p.deleted_metric_ids.is_empty() && p.deleted_metric_ids.has(metric_id))
    }

    /// Calls `f` with the search among the series of `tenant` in the index of the current partition.
    pub(super) fn with_search<R>(&mut self, tenant: Tenant, f: impl FnOnce(&mut IndexSearch<'_>) -> R) -> R {
        self.partition.as_mut().expect("BUG: set_partition must be called before").pt.with_search(tenant, f)
    }

    /// Registers the first error.
    pub(super) fn warn(&mut self, message: impl FnOnce(&mut Self) -> String) {
        if self.first_warn.is_none() {
            self.first_warn = Some(message(self));
        }
    }

    /// Returns the full raw name.
    pub(super) fn join_name(&mut self, name: Name<'_>) -> &[u8] {
        join_metric_name_raw(&mut self.raw_name, name.labels, name.metric_group);
        &self.raw_name
    }

    /// Fills `self.mn` and `self.metric_name`. Returns `None` if the name is invalid.
    pub(super) fn parse_name(&mut self, name: Name<'_>) -> Option<()> {
        join_metric_name_raw(&mut self.raw_name, name.labels, name.metric_group);
        self.parse_raw_name()
    }

    /// The same as [`Self::parse_name`] for the name from [`Self::pending_names`].
    pub(super) fn parse_pending_name(&mut self, p: &PendingDate) -> Option<()> {
        self.raw_name.clear();
        self.raw_name.extend_from_slice(&self.pending_names[p.name_start..p.name_end]);
        self.parse_raw_name()
    }

    fn parse_raw_name(&mut self) -> Option<()> {
        if let Err(e) = self.mn.unmarshal_raw(&self.raw_name) {
            self.counts.invalid_raw_metric_names += 1;
            self.warn(|b| format!("cannot unmarshal MetricNameRaw {}: {e:#}", quote_bytes(&b.raw_name)));
            return None;
        }
        self.mn.sort_tags();
        self.metric_name.clear();
        self.mn.marshal(&mut self.metric_name);
        Some(())
    }

    pub(super) fn add_to_pending_hour_entries(&mut self, hour: u64, tsid: &Tsid) {
        if hour == self.hm_curr.hour && !self.hm_curr.metric_ids.has(tsid.metric_id) {
            self.pending_hour_entries.push(tsid.metric_id);
            self.pending_hour_tenants.add(tsid.tenant, tsid.metric_id);
        }
    }

    /// Registers pending metric ids and propagates the counters to the storage.
    pub(super) fn finish(&mut self, s: &Storage) {
        // The ids below tell other threads that the entries are already in the per-day index.
        self.create_pending_per_day_indexes(s);
        if !self.pending_hour_entries.is_empty() {
            let mut pending = s.pending_hour_entries.lock();
            // The hour could change since the start of the batch. Then the ids may be registered only for the previous day.
            if s.curr_hour_metric_ids.read().hour == self.hm_curr.hour {
                pending.metric_ids.add_multi(&self.pending_hour_entries);
                pending.by_tenant.union(&self.pending_hour_tenants);
            }
        }
        if !self.pending_next_day_metric_ids.is_empty() {
            let mut pending = s.pending_next_day_metric_ids.lock();
            // The same for the date.
            if s.next_day_metric_ids.read().date == self.current_hour / 24 {
                pending.add_multi(&self.pending_next_day_metric_ids);
            }
        }

        s.tsid_cache.add_requests(&self.requests);
        let c = &s.counters;
        for (dst, n) in [
            (&c.too_small_timestamp_rows, self.counts.too_small_timestamp_rows),
            (&c.too_big_timestamp_rows, self.counts.too_big_timestamp_rows),
            (&c.invalid_raw_metric_names, self.counts.invalid_raw_metric_names),
            (&c.slow_row_inserts, self.counts.slow_row_inserts),
            (&c.slow_per_day_index_inserts, self.counts.slow_per_day_index_inserts),
            (&c.new_timeseries_created, self.counts.new_timeseries_created),
            (&c.timeseries_repopulated, self.counts.timeseries_repopulated),
            (&c.timeseries_pre_created, self.counts.timeseries_pre_created),
        ] {
            if n > 0 {
                dst.fetch_add(n, Ordering::Relaxed);
            }
        }
    }
}
