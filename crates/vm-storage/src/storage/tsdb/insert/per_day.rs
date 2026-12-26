//! Registration of series in the per-day index.
use super::batch::{Batch, Name, PendingDate, SearchedPartition};
use super::prefill::series_share;
use crate::storage::metric_name::marshal_metric_group_raw;
use crate::storage::time::MSEC_PER_DAY;
use crate::storage::tsdb::Storage;
use crate::storage::tsid::Tsid;

impl Batch {
    /// Returns true if active series must be gradually registered for the next day.
    ///
    /// This is done during the last hour of the day in order to reduce CPU usage spike and slowdown at the beginning
    /// of the next day, when entries for all the active series must be added to the index.
    /// See <https://github.com/VictoriaMetrics/VictoriaMetrics/issues/430>
    ///
    /// If the next day is in another partition, then this is done by `prefill_next_index_db`.
    pub(super) fn is_next_day_prefill_needed(&self, hour: u64) -> bool {
        self.next_day_share > 0.0 && hour == self.current_hour && self.hm_curr.idb_id == self.next_day.idb_id
    }

    /// Makes sure the series is registered in the per-day index for the date of the sample.
    pub(super) fn update_per_date_data(&mut self, s: &Storage, name: Name<'_>, tsid: &Tsid, (date, hour): (u64, u64)) {
        let metric_id = tsid.metric_id;
        if s.disable_per_day_index || self.last_date_metric_id == (date, metric_id) {
            // The second case is for bulk import of multiple rows with the same (date, metric id) pairs.
            return;
        }
        self.last_date_metric_id = (date, metric_id);

        if self.is_next_day_prefill_needed(hour)
            && series_share(metric_id) < self.next_day_share
            && !self.next_day.metric_ids.has(metric_id)
        {
            self.add_pending_date(name, tsid, date + 1);
            self.pending_next_day_metric_ids.push(metric_id);
        }

        // Do not check just created series in the cache of the index, since this forces expensive synchronization of
        // the cache for every new series.
        let is_new = self.last_created_metric_id == metric_id;
        if !is_new && !self.is_registered_for_date(date, metric_id) {
            // Slow path: store the entry in the index.
            self.add_pending_date(name, tsid, date);
            return;
        }
        // Let the next samples of the series take the fast path.
        let is_registered_for_hour = hour == self.hm_curr.hour && self.hm_curr.metric_ids.has(metric_id);
        let registered = (Some(date), is_registered_for_hour.then_some(hour));
        s.tsid_cache.set_registered(name.labels_hash, name.labels, name.metric_group, metric_id, registered);
    }

    fn is_registered_for_date(&self, date: u64, metric_id: u64) -> bool {
        // At 00:00 UTC the ids registered for the next day become equivalent to the ids seen during the current hour.
        // Use them during the first hour of the day, since the latter ones aren't populated yet.
        (self.is_first_hour_of_day && date == self.next_day.date + 1 && self.next_day.metric_ids.has(metric_id))
            // Ids seen during the current and the previous hour are already registered for their day.
            || (date == self.hm_curr.hour / 24 && self.hm_curr.metric_ids.has(metric_id))
            || (date == self.hm_prev.hour / 24 && self.hm_prev.metric_ids.has(metric_id))
            || self.idb().date_metric_id_cache().has(date, metric_id)
    }

    fn add_pending_date(&mut self, name: Name<'_>, tsid: &Tsid, date: u64) {
        let name_start = self.pending_names.len();
        self.pending_names.extend_from_slice(name.labels);
        marshal_metric_group_raw(&mut self.pending_names, name.metric_group);
        self.pending_dates.push(PendingDate { date, tsid: *tsid, name_start, name_end: self.pending_names.len() });
    }

    /// Adds pending entries to the per-day index.
    pub(super) fn create_pending_per_day_indexes(&mut self, s: &Storage) {
        if !self.pending_next_day_metric_ids.is_empty() {
            s.pending_next_day_metric_ids.lock().add_multi(&self.pending_next_day_metric_ids);
        }
        if self.pending_dates.is_empty() {
            // Fast path - there are no new (date, metric id) entries.
            return;
        }
        self.counts.slow_per_day_index_inserts += self.pending_dates.len() as u64;

        // Sort the entries in order to speed up the search in the loop below.
        let mut pending = std::mem::take(&mut self.pending_dates);
        pending.sort_unstable_by_key(|p| (p.date, p.tsid.metric_id));
        let mut partition: Option<SearchedPartition> = None;
        for p in &pending {
            let timestamp = p.date as i64 * MSEC_PER_DAY;
            let mut pt = match partition.take() {
                Some(pt) if pt.ptw.pt().has_timestamp(timestamp) => pt,
                _ => SearchedPartition::new(s.tb.must_get_partition(timestamp)),
            };
            // It is OK if the entry is added multiple times to the index by concurrent threads.
            if !pt.with_search(|is| is.has_date_metric_id(p.date, p.tsid.metric_id))
                && self.parse_pending_name(p).is_some()
            {
                pt.ptw.idb().create_per_day_indexes(p.date, &p.tsid, &self.metric_name);
                self.counts.timeseries_repopulated += 1;
            }
            partition = Some(pt);
        }
    }
}
