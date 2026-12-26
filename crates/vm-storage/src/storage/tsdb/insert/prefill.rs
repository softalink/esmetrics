//! Pre-filling of the index for the next month.
use super::batch::{Batch, Name, SearchedPartition};
use crate::storage::time::{MSEC_PER_DAY, TimeRange};
use crate::storage::tsdb::Storage;
use crate::storage::tsid::Tsid;

/// The partition for the next month, when it is time to pre-fill its index.
///
/// The index is gradually pre-populated during the last seconds of the current month in order to reduce spikes in CPU
/// and disk IO usage just after the switch.
///
/// See <https://github.com/VictoriaMetrics/VictoriaMetrics/issues/1401>
pub(super) struct NextMonth {
    pt: SearchedPartition,
    /// The timestamps of samples, whose series must be registered.
    pub(super) tr: TimeRange,
    /// The first date of the next month.
    date: u64,
    /// The share of series, which are registered later. It decreases from 1 to 0.
    min_share: f64,
}

impl NextMonth {
    /// Returns `None` if it is too early to pre-fill the index.
    pub(super) fn new(s: &Storage, now_secs: i64) -> Option<Self> {
        let next_month = TimeRange::from_partition_timestamp(now_secs * 1000).max_timestamp + 1;
        let secs_left = next_month / 1000 - now_secs;
        if secs_left >= s.idb_prefill_start_secs {
            return None;
        }
        Some(Self {
            pt: SearchedPartition::new(s.tb.must_get_partition(next_month)),
            tr: TimeRange {
                min_timestamp: next_month - s.idb_prefill_start_secs * 1000,
                max_timestamp: next_month - 1,
            },
            date: (next_month / MSEC_PER_DAY) as u64,
            min_share: secs_left as f64 / s.idb_prefill_start_secs as f64,
        })
    }
}

/// Returns a pseudo-random number in the range `[0..1)`, which is always the same for the given id.
pub(super) fn series_share(metric_id: u64) -> f64 {
    let mut x = metric_id;
    x ^= x >> 12;
    x ^= x << 25;
    x ^= x >> 27;
    x = x.wrapping_mul(2_685_821_657_736_338_717);
    f64::from(x as u32) / (1_u64 << 32) as f64
}

impl Batch {
    pub(super) fn prefill_next_index_db(&mut self, name: Name<'_>, tsid: &Tsid, timestamp: i64) {
        let Some(next) = &mut self.next_month else { return };
        if !next.tr.contains(timestamp) || series_share(tsid.metric_id) < next.min_share {
            return;
        }
        let (date, metric_id) = (next.date, tsid.metric_id);
        // It checks the index which is enabled.
        if next.pt.with_search(|is| is.has_series(date, metric_id)) || self.parse_name(name).is_none() {
            return;
        }
        if let Some(next) = &self.next_month {
            next.pt.ptw.idb().create_all_indexes(date, tsid, &self.metric_name);
            self.counts.timeseries_pre_created += 1;
        }
    }
}
