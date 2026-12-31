//! Search for label names and label values.
use std::collections::HashSet;
use std::sync::Arc;

use anyhow::{Context, Result};
use esm_runtime::panicf;
use esm_runtime::querytracer::Tracer;
use esm_util::uint64set::Set;

use super::filters::{Filters, Span, is_single_metric_name_filter};
use super::per_day::RangeSearch;
use super::row::TagRow;
use super::search::{Buffers, PaceLimiter, marshal_common_prefix_for_date, set_key, tag_ns_prefix};
use super::{IndexDb, IndexSearch};
use crate::storage::index_key::{
    COMPOSITE_TAG_KEY_PREFIX, NS_PREFIX_TAG_TO_METRIC_IDS, TAG_SEPARATOR_CHAR, is_artificial_tag_key,
    marshal_common_prefix, marshal_composite_tag_key, marshal_tag_value, marshal_tag_value_no_trailing_tag_separator,
    unescape_tag_value, unmarshal_composite_tag_key,
};
use crate::storage::metric_name::{METRIC_GROUP_TAG_KEY, MarshaledMetricName};
use crate::storage::partition::{CancelCheck, PartitionIndex};
use crate::storage::quote::quote_bytes;
use crate::storage::tag_filters::{TagFilter, TagFilters, check_tenant, get_common_metric_name_for_tag_filterss};
use crate::storage::time::TimeRange;
use crate::tenant::Tenant;

/// A set of strings, which may be invalid UTF-8.
pub type StringSet = HashSet<Vec<u8>>;

/// Adds the sets found for separate dates until there are at least `max_items` items.
pub(super) fn merge_sets(sets: Vec<StringSet>, max_items: usize) -> StringSet {
    let mut result = StringSet::new();
    for set in sets {
        if result.len() >= max_items {
            break;
        }
        result.extend(set);
    }
    result
}

fn unescape(escaped: &[u8]) -> Result<Vec<u8>> {
    let mut s = Vec::with_capacity(escaped.len());
    unescape_tag_value(&mut s, escaped)?;
    Ok(s)
}

impl IndexDb {
    /// Returns all the label names of `tenant`, which match the given `tfss` on the given `tr`.
    #[expect(clippy::too_many_arguments, reason = "the same arguments as in Go")]
    pub fn search_label_names(
        &self,
        ctx: CancelCheck<'_>,
        qt: &Tracer,
        tenant: Tenant,
        tfss: &[Arc<TagFilters>],
        tr: TimeRange,
        max_label_names: usize,
        max_metrics: usize,
    ) -> Result<StringSet> {
        let qt = Span::new(
            qt,
            format_args!(
                "search label names: filters={}, timeRange={tr}, maxLabelNames={max_label_names}, maxMetrics={max_metrics}",
                Filters(tfss)
            ),
        );
        check_tenant(tenant, tfss)?;
        let Some(tr) = self.adjust_time_range(&qt, tenant, tr) else { return Ok(StringSet::new()) };
        let limits = &[("maxLabelNames", max_label_names), ("maxMetrics", max_metrics)];
        let lns = RangeSearch { ctx, what: "label names", label_name: None, tfss, limits }
            .run(
                &qt,
                tr,
                |qt, date| self.search_label_names_by_date(ctx, qt, tenant, date, tfss, max_label_names, max_metrics),
                |_, sets| Ok(merge_sets(sets, max_label_names)),
            )
            .map_err(|e| self.wrap_error("search label names", e))?;
        qt.printf(format_args!("found {} label names", lns.len()));
        Ok(lns)
    }

    #[expect(clippy::too_many_arguments, reason = "the same arguments as in Go")]
    fn search_label_names_by_date(
        &self,
        ctx: CancelCheck<'_>,
        qt: &Tracer,
        tenant: Tenant,
        date: u64,
        tfss: &[Arc<TagFilters>],
        max_label_names: usize,
        max_metrics: usize,
    ) -> Result<StringSet> {
        let mut filter = None;
        // Skip searching metricIDs and instead search the index directly for simple label name queries that only include
        // tfss with single exact metric name match. For example:
        //
        // /api/v1/labels?match=up or /api/v1/labels?extra_filters=up
        //
        // See https://github.com/VictoriaMetrics/VictoriaMetrics/pull/9489
        if !is_single_metric_name_filter(tfss) {
            filter = self.search_metric_ids_by_date_and_filters(ctx, qt, date, tfss, max_metrics)?;
            if let Some(filter) = &filter
                && filter.len() <= self.env.max_metric_ids_for_direct_labels_lookup
            {
                // It is faster to obtain label names by metricIDs from the filter
                // instead of scanning the inverted index for the matching filters.
                // This should help https://github.com/VictoriaMetrics/VictoriaMetrics/issues/2978
                return self.index_search(tenant).get_label_names_for_metric_ids(
                    ctx,
                    qt,
                    date,
                    filter,
                    max_label_names,
                );
            }
        }
        let metric_name = get_common_metric_name_for_tag_filterss(tfss).filter(|name| !name.is_empty());
        self.index_search(tenant).scan_label_names(ctx, date, metric_name, filter.as_deref(), max_label_names)
    }

    /// Returns label values for the given `label_name`, `tfss` and `tr`.
    #[expect(clippy::too_many_arguments, reason = "the same arguments as in Go")]
    pub fn search_label_values(
        &self,
        ctx: CancelCheck<'_>,
        qt: &Tracer,
        tenant: Tenant,
        label_name: &[u8],
        tfss: &[Arc<TagFilters>],
        tr: TimeRange,
        max_label_values: usize,
        max_metrics: usize,
    ) -> Result<StringSet> {
        let qt = Span::new(
            qt,
            format_args!(
                "search label values: labelName={}, filters={}, timeRange={tr}, maxLabelNames={max_label_values}, maxMetrics={max_metrics}",
                quote_bytes(label_name),
                Filters(tfss)
            ),
        );
        check_tenant(tenant, tfss)?;
        let Some(tr) = self.adjust_time_range(&qt, tenant, tr) else { return Ok(StringSet::new()) };
        let lvs = self
            .search_label_values_internal(ctx, &qt, tenant, label_name, tfss, tr, max_label_values, max_metrics)
            .map_err(|e| self.wrap_error("search label values", e))?;
        qt.printf(format_args!("found {} label values", lvs.len()));
        Ok(lvs)
    }

    #[expect(clippy::too_many_arguments, reason = "the same arguments as in Go")]
    fn search_label_values_internal(
        &self,
        ctx: CancelCheck<'_>,
        qt: &Tracer,
        tenant: Tenant,
        label_name: &[u8],
        tfss: &[Arc<TagFilters>],
        tr: TimeRange,
        max_label_values: usize,
        max_metrics: usize,
    ) -> Result<StringSet> {
        // __name__ label is encoded as empty string in indexdb.
        let key = if label_name == METRIC_GROUP_TAG_KEY { &[] } else { label_name };
        let label = quote_bytes(label_name);
        if let [tfs] = tfss
            && let [tf] = &tfs.tfs[..]
            && tf.key == key
        {
            // tfss contains only a single filter on label_name. It is faster searching for label values without
            // any filters and limits and then later applying the filter and the limit to the found label values.
            qt.printf(format_args!("search up to {max_metrics} values for the label {label} on the time range {tr}"));

            let mut lvs = self.search_label_values_on_time_range(ctx, qt, tenant, label_name, &[], tr, max_metrics)?;
            let n = lvs.len();
            filter_label_values(tenant, &mut lvs, tf, key);
            qt.printf(format_args!("found {} out of {n} values for the label {label} after filtering", lvs.len()));
            if lvs.len() >= max_label_values {
                // We found at least max_label_values unique values for the label with the given filters.
                // It is OK returning all these values instead of falling back to the slow search.
                qt.printf(format_args!(
                    "leave {max_label_values} out of {} values for the label {label} because of the limit",
                    lvs.len()
                ));
                return Ok(lvs);
            }
            if n != max_metrics {
                return Ok(lvs);
            }
            qt.printf(format_args!("fall back to slow search because only a subset of label values is found"));
        }
        // Go limits the number of values by maxMetrics here. The caller applies the limit on label values.
        self.search_label_values_on_time_range(ctx, qt, tenant, label_name, tfss, tr, max_metrics)
    }

    #[expect(clippy::too_many_arguments, reason = "the same arguments as in Go")]
    fn search_label_values_on_time_range(
        &self,
        ctx: CancelCheck<'_>,
        qt: &Tracer,
        tenant: Tenant,
        label_name: &[u8],
        tfss: &[Arc<TagFilters>],
        tr: TimeRange,
        max_metrics: usize,
    ) -> Result<StringSet> {
        let limits = &[("maxLabelValues", max_metrics), ("maxMetrics", max_metrics)];
        let mut lvs = RangeSearch { ctx, what: "label values", label_name: Some(label_name), tfss, limits }.run(
            qt,
            tr,
            |qt, date| self.search_label_values_by_date(ctx, qt, tenant, date, label_name, tfss, max_metrics),
            |_, sets| Ok(merge_sets(sets, max_metrics)),
        )?;
        // Skip empty values, since they have no any meaning.
        // See https://github.com/VictoriaMetrics/VictoriaMetrics/issues/600
        lvs.remove(&[][..]);
        Ok(lvs)
    }

    #[expect(clippy::too_many_arguments, reason = "the same arguments as in Go")]
    fn search_label_values_by_date(
        &self,
        ctx: CancelCheck<'_>,
        qt: &Tracer,
        tenant: Tenant,
        date: u64,
        label_name: &[u8],
        tfss: &[Arc<TagFilters>],
        max_metrics: usize,
    ) -> Result<StringSet> {
        let is_metric_group = label_name.is_empty() || label_name == METRIC_GROUP_TAG_KEY;
        let mut filter = None;
        // Skip searching metricIDs and instead search the index directly for simple label value queries
        // that only include the label_name and tfss with single exact metric name match. For example:
        //
        // /api/v1/label/job/values?match=up or /api/v1/label/job/values?extra_filters=up
        //
        // See https://github.com/VictoriaMetrics/VictoriaMetrics/pull/9489
        if is_metric_group || !is_single_metric_name_filter(tfss) {
            filter = self.search_metric_ids_by_date_and_filters(ctx, qt, date, tfss, max_metrics)?;
            if let Some(filter) = &filter
                && filter.len() <= self.env.max_metric_ids_for_direct_labels_lookup
            {
                // It is faster to obtain label values by metricIDs from the filter
                // instead of scanning the inverted index for the matching filters.
                // This should help https://github.com/VictoriaMetrics/VictoriaMetrics/issues/2978
                let label_name = if is_metric_group { METRIC_GROUP_TAG_KEY } else { label_name };
                return self.index_search(tenant).get_label_values_for_metric_ids(
                    ctx,
                    qt,
                    date,
                    label_name,
                    filter,
                    max_metrics,
                );
            }
        }
        let mut key = Vec::new();
        if !is_metric_group {
            match get_common_metric_name_for_tag_filterss(tfss).filter(|name| !name.is_empty()) {
                Some(name) => marshal_composite_tag_key(&mut key, name, label_name),
                None => key.extend_from_slice(label_name),
            }
        }
        self.index_search(tenant).scan_label_values(ctx, date, &key, filter.as_deref(), max_metrics)
    }
}

/// Leaves only the values of the label `key`, which match `tf`.
fn filter_label_values(tenant: Tenant, lvs: &mut StringSet, tf: &TagFilter, key: &[u8]) {
    let mut prefix = Vec::new();
    marshal_common_prefix(&mut prefix, NS_PREFIX_TAG_TO_METRIC_IDS, tenant);
    marshal_tag_value(&mut prefix, key);
    let mut b = Vec::new();
    lvs.retain(|lv| {
        set_key(&mut b, &[&prefix]);
        marshal_tag_value(&mut b, lv);
        tf.is_match(&b).unwrap_or_else(|e| {
            panicf!("BUG: cannot match label {}={} with tagFilter {tf}: {e:#}", quote_bytes(key), quote_bytes(lv))
        })
    });
}

impl IndexSearch<'_> {
    /// Searches for label names in tag->metricIDs rows with metric ids from `filter`, or in all the rows if it is `None`.
    ///
    /// If `metric_name` is given, then only the composite tags for this name are scanned.
    fn scan_label_names(
        &mut self,
        ctx: CancelCheck<'_>,
        date: u64,
        metric_name: Option<&[u8]>,
        filter: Option<&Set>,
        max_label_names: usize,
    ) -> Result<StringSet> {
        let dmis = self.db.deleted_metric_ids();
        let Buffers { ts, kb, value: prev_label_name, .. } = &mut *self.b;
        prev_label_name.clear();
        let mut date_prefix = Vec::new();
        marshal_common_prefix_for_date(&mut date_prefix, self.tenant, date);
        let mut prefix = date_prefix.clone();
        if let Some(name) = metric_name {
            let mut composite_key = Vec::new();
            marshal_composite_tag_key(&mut composite_key, name, &[]);
            marshal_tag_value_no_trailing_tag_separator(&mut prefix, &composite_key);
        }
        let is_composite = metric_name.is_some();
        let mut is_metric_group_seen = false;
        let mut lns = StringSet::new();
        let mut pace_limiter = PaceLimiter::fast(ctx);
        ts.seek(&prefix);
        while lns.len() < max_label_names
            && ts.next_item().with_context(|| format!("error during search for prefix {}", quote_bytes(&prefix)))?
        {
            pace_limiter.check()?;
            let item = ts.item();
            if !item.starts_with(&prefix) {
                break;
            }
            let row = TagRow::new(item, tag_ns_prefix(date))?;
            if row.metric_ids.count_matching(filter, &dmis) == 0 {
                continue;
            }
            // Artificial keys have no escaped chars at the start, so there is no need in unescaping the name.
            let label_name = row.tag.key();
            is_metric_group_seen |= label_name.is_empty() || is_composite;
            if (!is_composite && is_artificial_tag_key(label_name)) || label_name == &prev_label_name[..] {
                // Search for the next tag key. The last char in the row prefix is the tag separator.
                // Just increment it in order to jump to the next tag key.
                if !is_composite && label_name.first() == Some(&COMPOSITE_TAG_KEY_PREFIX) {
                    // skip composite tag entries
                    set_key(kb, &[&date_prefix, &[COMPOSITE_TAG_KEY_PREFIX + 1]]);
                } else {
                    set_key(kb, &[&date_prefix, label_name, &[TAG_SEPARATOR_CHAR + 1]]);
                }
                ts.seek(kb);
                continue;
            }
            let mut name = unescape(label_name)?;
            if is_composite {
                name = unmarshal_composite_tag_key(&name).context("cannot unmarshal composite tag key")?.1.to_vec();
            }
            lns.insert(name);
            set_key(prev_label_name, &[label_name]);
        }
        if is_metric_group_seen {
            lns.insert(METRIC_GROUP_TAG_KEY.to_vec());
        }
        Ok(lns)
    }

    fn get_label_names_for_metric_ids(
        &mut self,
        ctx: CancelCheck<'_>,
        qt: &Tracer,
        date: u64,
        metric_ids: &Set,
        max_label_names: usize,
    ) -> Result<StringSet> {
        // Escaped names.
        let mut found = StringSet::new();
        let mut is_metric_name_found = false;
        self.for_each_metric_name(ctx, date, metric_ids, |mn| {
            // Indicates that at least one metric name has been found by metric id
            // and therefore the __name__ label name must be added to the search result.
            // The number of found names is unreliable for this, since metrics may have no labels.
            is_metric_name_found = true;
            for tag in mn.tags() {
                if found.contains(tag.key()) {
                    continue;
                }
                found.insert(tag.key().to_vec());
                // Leave the room for __name__ label name.
                if found.len() + 1 >= max_label_names {
                    qt.printf(format_args!("hit the limit on the number of unique label names: {max_label_names}"));
                    return false;
                }
            }
            true
        })?;
        qt.printf(format_args!("get {} distinct label names from {} metricIDs", found.len(), metric_ids.len()));
        let mut lns = found.iter().map(|name| unescape(name)).collect::<Result<StringSet>>()?;
        if is_metric_name_found {
            lns.insert(METRIC_GROUP_TAG_KEY.to_vec());
        }
        Ok(lns)
    }

    /// Searches for values of the tag `key` in rows with metric ids from `filter`, or in all the rows if it is `None`.
    fn scan_label_values(
        &mut self,
        ctx: CancelCheck<'_>,
        date: u64,
        key: &[u8],
        filter: Option<&Set>,
        max_label_values: usize,
    ) -> Result<StringSet> {
        let dmis = self.db.deleted_metric_ids();
        let Buffers { ts, kb, value: prev_label_value, .. } = &mut *self.b;
        prev_label_value.clear();
        let mut prefix = Vec::new();
        marshal_common_prefix_for_date(&mut prefix, self.tenant, date);
        marshal_tag_value(&mut prefix, key);
        let mut lvs = StringSet::new();
        let mut pace_limiter = PaceLimiter::fast(ctx);
        ts.seek(&prefix);
        while lvs.len() < max_label_values
            && ts
                .next_item()
                .with_context(|| format!("error when searching for tag name prefix {}", quote_bytes(&prefix)))?
        {
            pace_limiter.check()?;
            let item = ts.item();
            if !item.starts_with(&prefix) {
                break;
            }
            let row = TagRow::new(item, tag_ns_prefix(date))?;
            if row.metric_ids.count_matching(filter, &dmis) == 0 {
                continue;
            }
            let label_value = row.tag.value();
            if label_value == &prev_label_value[..] {
                // Search for the next tag value. The last char in the row prefix is the tag separator.
                // Just increment it in order to jump to the next tag value.
                set_key(kb, &[&prefix, label_value, &[TAG_SEPARATOR_CHAR + 1]]);
                ts.seek(kb);
                continue;
            }
            lvs.insert(unescape(label_value)?);
            set_key(prev_label_value, &[label_value]);
        }
        Ok(lvs)
    }

    fn get_label_values_for_metric_ids(
        &mut self,
        ctx: CancelCheck<'_>,
        qt: &Tracer,
        date: u64,
        label_name: &[u8],
        metric_ids: &Set,
        max_label_values: usize,
    ) -> Result<StringSet> {
        let mut escaped_name = Vec::new();
        marshal_tag_value_no_trailing_tag_separator(&mut escaped_name, label_name);
        // Escaped values.
        let mut found = StringSet::new();
        self.for_each_metric_name(ctx, date, metric_ids, |mn| {
            let value = if label_name == METRIC_GROUP_TAG_KEY {
                &mn.group[..mn.group.len() - 1]
            } else {
                mn.tags().find(|tag| tag.key() == escaped_name).map_or(&[][..], |tag| tag.value())
            };
            if !found.contains(value) {
                found.insert(value.to_vec());
                if found.len() >= max_label_values {
                    qt.printf(format_args!(
                        "hit the limit on the number of unique label values for label {}: {max_label_values}",
                        quote_bytes(label_name)
                    ));
                    return false;
                }
            }
            true
        })?;
        qt.printf(format_args!(
            "get {} distinct values for label {} from {} metricIDs",
            found.len(),
            quote_bytes(label_name),
            metric_ids.len()
        ));
        found.iter().map(|value| unescape(value)).collect()
    }

    /// Calls `f` for the names of non-deleted metrics until it returns false.
    fn for_each_metric_name(
        &mut self,
        ctx: CancelCheck<'_>,
        date: u64,
        metric_ids: &Set,
        mut f: impl FnMut(&MarshaledMetricName<'_>) -> bool,
    ) -> Result<()> {
        let dmis = self.db.deleted_metric_ids();
        let mut metric_name = std::mem::take(&mut self.b.value);
        let mut pace_limiter = PaceLimiter::fast(ctx);
        let mut result = Ok(());
        metric_ids.for_each(|ids| {
            for &metric_id in ids {
                result = pace_limiter.check();
                if result.is_err() {
                    return false;
                }
                metric_name.clear();
                // It is likely the metricID->metricName entry didn't propagate to inverted index yet
                // if it is missing. Skip this metricID for now.
                if dmis.has(metric_id) || !self.search_metric_name_with_cache(&mut metric_name, date, metric_id) {
                    continue;
                }
                let mn = MarshaledMetricName::new(&metric_name).unwrap_or_else(|e| {
                    panicf!("FATAL: cannot unmarshal metricName {}: {e:#}", quote_bytes(&metric_name))
                });
                if !f(&mn) {
                    return false;
                }
            }
            true
        });
        self.b.value = metric_name;
        result
    }
}

#[cfg(test)]
mod tests;
