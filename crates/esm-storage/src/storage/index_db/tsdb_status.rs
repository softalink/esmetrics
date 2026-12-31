//! Collecting data for `/api/v1/status/tsdb`.
use std::sync::Arc;

use anyhow::{Context, Result};
use esm_runtime::querytracer::Tracer;

use super::filters::{Filters, Span};
use super::row::TagRow;
use super::search::{Buffers, PaceLimiter, marshal_common_prefix_for_date, set_key, tag_ns_prefix};
use super::{IndexDb, IndexSearch};
use crate::storage::index_key::{
    COMPOSITE_TAG_KEY_PREFIX, TAG_SEPARATOR_CHAR, is_artificial_tag_key, unescape_tag_value,
};
use crate::storage::metric_name::METRIC_GROUP_TAG_KEY;
use crate::storage::metricnamestats::StatRecord;
use crate::storage::partition::{CancelCheck, PartitionIndex};
use crate::storage::quote::quote_bytes;
use crate::storage::tag_filters::{TagFilters, check_tenant};
use crate::storage::time::date_to_string;
use crate::tenant::Tenant;
use esm_util::uint64set::Set;

/// Data for `/api/v1/status/tsdb`.
///
/// See <https://prometheus.io/docs/prometheus/latest/querying/api/#tsdb-stats>
#[derive(Clone, Debug, Default)]
pub struct TsdbStatus {
    pub total_series: u64,
    pub total_label_value_pairs: u64,
    pub series_count_by_metric_name: Vec<TopHeapEntry>,
    pub series_count_by_label_name: Vec<TopHeapEntry>,
    pub series_count_by_focus_label_value: Vec<TopHeapEntry>,
    pub series_count_by_label_value_pair: Vec<TopHeapEntry>,
    pub label_value_count_by_label_name: Vec<TopHeapEntry>,
    /// It is filled by the storage.
    pub series_query_stats_by_metric_name: Vec<StatRecord>,
}

impl TsdbStatus {
    pub fn has_entries(&self) -> bool {
        !self.series_count_by_label_value_pair.is_empty()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TopHeapEntry {
    /// It may be invalid UTF-8.
    pub name: Vec<u8>,
    pub count: u64,
}

/// Collects entries with the maximum counts.
///
/// It must work in the same way as Go's `container/heap`, since the order of operations defines
/// which of the entries with equal counts are left.
struct TopHeap {
    top_n: usize,
    a: Vec<TopHeapEntry>,
}

impl TopHeap {
    fn new(top_n: usize) -> Self {
        Self { top_n, a: Vec::new() }
    }

    fn push(&mut self, name: &[u8], count: u64) {
        if count == 0 {
            return;
        }
        if self.a.len() < self.top_n {
            self.a.push(TopHeapEntry { name: name.to_vec(), count });
            self.up(self.a.len() - 1);
            return;
        }
        if let Some(min) = self.a.first_mut()
            && count > min.count
        {
            *min = TopHeapEntry { name: name.to_vec(), count };
            self.down();
        }
    }

    fn up(&mut self, mut i: usize) {
        while i > 0 {
            let parent = (i - 1) / 2;
            if self.a[i].count >= self.a[parent].count {
                break;
            }
            self.a.swap(i, parent);
            i = parent;
        }
    }

    fn down(&mut self) {
        let mut i = 0;
        loop {
            let mut child = 2 * i + 1;
            if child >= self.a.len() {
                break;
            }
            if self.a.get(child + 1).is_some_and(|right| right.count < self.a[child].count) {
                child += 1;
            }
            if self.a[child].count >= self.a[i].count {
                break;
            }
            self.a.swap(i, child);
            i = child;
        }
    }

    fn into_sorted(mut self) -> Vec<TopHeapEntry> {
        self.a.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.name.cmp(&b.name)));
        self.a
    }
}

impl IndexDb {
    /// Returns `top_n` entries of every kind for the given `tfss`, `date` and `focus_label`.
    #[expect(clippy::too_many_arguments, reason = "the same arguments as in Go")]
    pub fn get_tsdb_status(
        &self,
        ctx: CancelCheck<'_>,
        qt: &Tracer,
        tenant: Tenant,
        tfss: &[Arc<TagFilters>],
        date: u64,
        focus_label: &[u8],
        top_n: usize,
        max_metrics: usize,
    ) -> Result<TsdbStatus> {
        let qt = Span::new(
            qt,
            format_args!(
                "collect TSDB status: filters={}, date={}, focusLabel={}, topN={top_n}, maxMetrics={max_metrics}",
                Filters(tfss),
                date_to_string(date),
                quote_bytes(focus_label)
            ),
        );
        check_tenant(tenant, tfss)?;
        let Some(date) = self.contains_date(tenant, date) else {
            qt.printf(format_args!("indexDB doesn't contain data for the given date: {}", date_to_string(date)));
            return Ok(TsdbStatus::default());
        };
        let collect = || {
            let filter = self.search_metric_ids_by_date_and_filters(ctx, &qt, date, tfss, max_metrics)?;
            if filter.as_ref().is_some_and(|filter| filter.is_empty()) {
                qt.printf(format_args!("no matching series for filter={}", Filters(tfss)));
                return Ok(TsdbStatus::default());
            }
            self.index_search(tenant).collect_tsdb_status(ctx, date, filter.as_deref(), focus_label, top_n)
        };
        collect().map_err(|e| self.wrap_error("collect TSDB status", e))
    }
}

/// Counts series in rows sorted by label name and label value.
struct Collector<'a> {
    focus_label: &'a [u8],

    by_metric_name: TopHeap,
    by_label_name: TopHeap,
    by_focus_label_value: TopHeap,
    by_label_value_pair: TopHeap,
    values_by_label_name: TopHeap,
    total_series: u64,
    total_label_value_pairs: u64,

    /// The current label name and value, which are escaped. `None` before the first row.
    current: Option<(Vec<u8>, Vec<u8>)>,
    values_by_current_name: u64,
    series_by_current_name: u64,
    series_by_current_value: u64,
}

impl Collector<'_> {
    fn add(&mut self, name: &[u8], value: &[u8], series_count: u64) -> Result<()> {
        let (is_new_name, is_new_value) = match &self.current {
            Some((prev_name, prev_value)) => (prev_name != name, prev_name != name || prev_value != value),
            None => (true, true),
        };
        if is_new_value {
            self.finish_value()?;
            if is_new_name {
                self.finish_name()?;
            }
            let (current_name, current_value) = self.current.get_or_insert_default();
            set_key(current_name, &[name]);
            set_key(current_value, &[value]);
            self.values_by_current_name += 1;
        }
        // It is OK if series can be counted multiple times in rare cases -
        // the returned number is an estimation.
        if name.is_empty() {
            self.total_series += series_count;
        }
        self.series_by_current_name += series_count;
        self.series_by_current_value += series_count;
        self.total_label_value_pairs += series_count;
        Ok(())
    }

    /// Returns unescaped current label name and value.
    fn current(&self) -> Result<Option<(Vec<u8>, Vec<u8>)>> {
        let Some((name, value)) = &self.current else { return Ok(None) };
        let (mut name_dst, mut value_dst) = (Vec::new(), Vec::new());
        unescape_tag_value(&mut name_dst, name)?;
        unescape_tag_value(&mut value_dst, value)?;
        if name_dst.is_empty() {
            name_dst.extend_from_slice(METRIC_GROUP_TAG_KEY);
        }
        Ok(Some((name_dst, value_dst)))
    }

    fn finish_value(&mut self) -> Result<()> {
        let count = std::mem::take(&mut self.series_by_current_value);
        let Some((name, value)) = self.current()? else { return Ok(()) };
        self.by_label_value_pair.push(&[&name, &b"="[..], &value].concat(), count);
        if name == METRIC_GROUP_TAG_KEY {
            self.by_metric_name.push(&value, count);
        }
        if name == self.focus_label {
            self.by_focus_label_value.push(&value, count);
        }
        Ok(())
    }

    fn finish_name(&mut self) -> Result<()> {
        let values_count = std::mem::take(&mut self.values_by_current_name);
        let series_count = std::mem::take(&mut self.series_by_current_name);
        let Some((name, _)) = self.current()? else { return Ok(()) };
        self.values_by_label_name.push(&name, values_count);
        self.by_label_name.push(&name, series_count);
        Ok(())
    }
}

impl IndexSearch<'_> {
    fn collect_tsdb_status(
        &mut self,
        ctx: CancelCheck<'_>,
        date: u64,
        filter: Option<&Set>,
        focus_label: &[u8],
        top_n: usize,
    ) -> Result<TsdbStatus> {
        let dmis = self.db.deleted_metric_ids();
        let Buffers { ts, kb, .. } = &mut *self.b;
        let mut c = Collector {
            focus_label,
            by_metric_name: TopHeap::new(top_n),
            by_label_name: TopHeap::new(top_n),
            by_focus_label_value: TopHeap::new(top_n),
            by_label_value_pair: TopHeap::new(top_n),
            values_by_label_name: TopHeap::new(top_n),
            total_series: 0,
            total_label_value_pairs: 0,
            current: None,
            values_by_current_name: 0,
            series_by_current_name: 0,
            series_by_current_value: 0,
        };
        let mut prefix = Vec::new();
        marshal_common_prefix_for_date(&mut prefix, self.tenant, date);
        let mut pace_limiter = PaceLimiter::fast(ctx);
        ts.seek(&prefix);
        while ts.next_item().context("error when counting time series by metric names")? {
            pace_limiter.check()?;
            let item = ts.item();
            if !item.starts_with(&prefix) {
                break;
            }
            let row = TagRow::new(item, tag_ns_prefix(date))?;
            let series_count = row.metric_ids.count_matching(filter, &dmis);
            if series_count == 0 {
                // Skip rows without matching metricIDs.
                continue;
            }
            let label_name = row.tag.key();
            if is_artificial_tag_key(label_name) {
                // Skip artificially created tag keys.
                if label_name.first() == Some(&COMPOSITE_TAG_KEY_PREFIX) {
                    set_key(kb, &[&prefix, &[COMPOSITE_TAG_KEY_PREFIX + 1]]);
                } else {
                    set_key(kb, &[&prefix, label_name, &[TAG_SEPARATOR_CHAR + 1]]);
                }
                ts.seek(kb);
                continue;
            }
            c.add(label_name, row.tag.value(), series_count as u64)?;
        }
        c.finish_value()?;
        c.finish_name()?;
        Ok(TsdbStatus {
            total_series: c.total_series,
            total_label_value_pairs: c.total_label_value_pairs,
            series_count_by_metric_name: c.by_metric_name.into_sorted(),
            series_count_by_label_name: c.by_label_name.into_sorted(),
            series_count_by_focus_label_value: c.by_focus_label_value.into_sorted(),
            series_count_by_label_value_pair: c.by_label_value_pair.into_sorted(),
            label_value_count_by_label_name: c.values_by_label_name.into_sorted(),
            series_query_stats_by_metric_name: Vec::new(),
        })
    }
}

#[cfg(test)]
mod tests;
