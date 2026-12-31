//! Search for metric ids matching a single tag filter.
use anyhow::{Context, Result, bail, ensure};
use esm_runtime::querytracer::Tracer;
use esm_runtime::{clock, panicf};
use esm_util::uint64set::Set;

use super::IndexSearch;
use super::filters::Span;
use super::row::{MAX_METRIC_IDS_PER_ROW, MetricIds};
use super::search::{Buffers, PaceLimiter, marshal_common_prefix_for_date, set_key};
use crate::storage::index_key::TAG_SEPARATOR_CHAR;
use crate::storage::partition::CancelCheck;
use crate::storage::quote::quote_bytes;
use crate::storage::tag_filters::{Positive, TagFilter};
use crate::storage::time::date_to_string;

/// The search for a tag filter needs more loops than allowed.
#[derive(Debug)]
pub(super) struct TooManyLoops;

impl std::fmt::Display for TooManyLoops {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("too many loops is needed for applying this filter")
    }
}

impl std::error::Error for TooManyLoops {}

/// Limits for the search by a tag filter.
pub(super) struct Budget {
    /// The search stops when it finds this number of ids.
    max_metrics: usize,
    /// The search fails with [`TooManyLoops`] if it needs more work.
    max_loops: i64,
    /// The number of performed loops.
    pub(super) loops: i64,
}

impl Budget {
    pub(super) fn new(max_metrics: usize, max_loops: i64) -> Self {
        Self { max_metrics, max_loops, loops: 0 }
    }

    /// Registers the scan of a row with the given number of ids.
    fn add_row(&mut self, ids: usize) -> Result<()> {
        self.loops += ids as i64;
        if self.loops > self.max_loops { Err(TooManyLoops.into()) } else { Ok(()) }
    }
}

/// Statistics collected by previous searches for a (date, tag filter).
#[derive(Clone, Copy, Default)]
pub(super) struct LoopsStats {
    /// The number of loops needed for finding all the matching ids.
    pub(super) loops: i64,
    /// The same when the filter is applied to already found ids.
    pub(super) filter_loops: i64,
    /// The unix timestamp of the last update.
    pub(super) timestamp: u64,
}

fn find_separator(b: &[u8]) -> Option<usize> {
    b.iter().position(|&ch| ch == TAG_SEPARATOR_CHAR)
}

/// Adds `src` to `dst` via the reused `buf`.
fn add_metric_ids(dst: &mut Set, src: MetricIds<'_>, buf: &mut Vec<u64>) {
    buf.clear();
    buf.extend(src.iter());
    dst.add_multi(buf);
}

impl IndexSearch<'_> {
    /// Returns ids matching `tf` on the given `date`, ignoring `tf.is_negative`.
    ///
    /// Returns ids which do not match `tf`, if it matches empty tags. They must be subtracted by the caller.
    pub(super) fn get_metric_ids_for_date_tag_filter(
        &mut self,
        ctx: CancelCheck<'_>,
        qt: &Tracer,
        tf: &TagFilter,
        date: u64,
        common_prefix: &[u8],
        budget: &mut Budget,
    ) -> Result<Set> {
        let &mut Budget { max_metrics, max_loops, .. } = budget;
        let qt = Span::new(
            qt,
            format_args!(
                "search metricIDs: filter={{{tf}}}, date={}, maxMetrics={max_metrics}, maxLoopsCount={max_loops}",
                date_to_string(date)
            ),
        );
        let Some(tf_suffix) = tf.prefix.strip_prefix(common_prefix) else {
            panicf!(
                "BUG: unexpected tf.prefix {}; must start with commonPrefix {}",
                quote_bytes(&tf.prefix),
                quote_bytes(common_prefix)
            );
        };
        let mut date_prefix = Vec::with_capacity(tf.prefix.len() + 8);
        marshal_common_prefix_for_date(&mut date_prefix, self.tenant, date);
        let prefix = [&date_prefix, tf_suffix].concat();
        let metric_ids = self.get_metric_ids_for_tag_filter(ctx, &qt, tf, &prefix, budget)?;
        if tf.is_negative || !tf.is_empty_match {
            return Ok(metric_ids);
        }
        // The tag filter, which matches empty label such as {foo=~"bar|"}
        // Convert it to negative filter, which matches {foo=~".+",foo!~"bar|"}.
        // This fixes https://github.com/VictoriaMetrics/VictoriaMetrics/issues/1601
        // See also https://github.com/VictoriaMetrics/VictoriaMetrics/issues/395
        let tf_gross = TagFilter::new(&date_prefix, &tf.key, b".+", false, true)
            .unwrap_or_else(|e| panicf!("BUG: cannot init tag filter: {{{}=~\".+\"}}: {e:#}", quote_bytes(&tf.key)));
        let mut m = self.get_metric_ids_for_tag_filter(ctx, &qt, &tf_gross, &tf_gross.prefix, budget)?;
        let m_len = m.len();
        m.subtract(&metric_ids);
        qt.printf(format_args!(
            "subtract {} metric ids for filter={{{}}} from {m_len} metric ids for filter={{{tf_gross}}}",
            metric_ids.len(),
            Positive(tf)
        ));
        qt.printf(format_args!("found {} metric ids, spent {} loops", m.len(), budget.loops));
        Ok(m)
    }

    /// Returns ids from the rows starting with `prefix`, which match `tf`. It ignores `tf.is_negative`.
    fn get_metric_ids_for_tag_filter(
        &mut self,
        ctx: CancelCheck<'_>,
        qt: &Tracer,
        tf: &TagFilter,
        prefix: &[u8],
        budget: &mut Budget,
    ) -> Result<Set> {
        let mut metric_ids = Set::default();
        let start_loops = budget.loops;
        let tf_display = Positive(tf);
        let (result, method, path) = if tf.or_suffixes.is_empty() {
            // Slow path - scan for all the rows with the given prefix.
            let result = self.scan_rows_for_tag_filter(ctx, tf, prefix, &mut metric_ids, budget);
            (result, "prefix", "slow")
        } else {
            // Fast path - seek for rows for each value from or_suffixes.
            let result = self.seek_or_suffixes(ctx, tf, prefix, &mut metric_ids, budget);
            (result, "exact", "fast")
        };
        qt.printf(format_args!(
            "found {} metric ids for filter={{{tf_display}}} using {method} search; spent {} loops",
            metric_ids.len(),
            budget.loops - start_loops
        ));
        result.with_context(|| {
            format!("error when searching for metricIDs for tagFilter in {path} path; tagFilter={tf_display}")
        })?;
        Ok(metric_ids)
    }

    fn scan_rows_for_tag_filter(
        &mut self,
        ctx: CancelCheck<'_>,
        tf: &TagFilter,
        prefix: &[u8],
        metric_ids: &mut Set,
        budget: &mut Budget,
    ) -> Result<()> {
        let Buffers { ts, kb, metric_ids: ids, value: prev_matching_suffix } = &mut *self.b;
        let mut has_prev_match = false;
        let mut pace_limiter = PaceLimiter::medium(ctx);
        ts.seek(prefix);
        while ts
            .next_item()
            .with_context(|| format!("error when searching for tag filter prefix {}", quote_bytes(prefix)))?
        {
            pace_limiter.check()?;
            let item = ts.item();
            let Some(tail) = item.strip_prefix(prefix) else { return Ok(()) };
            let Some(n) = find_separator(tail) else {
                bail!(
                    "invalid tag->metricIDs line {}: cannot find tagSeparatorChar={TAG_SEPARATOR_CHAR}",
                    quote_bytes(item)
                );
            };
            let (suffix, tail) = tail.split_at(n + 1);
            let row_ids = MetricIds::new(item, tail)?;
            budget.add_row(row_ids.len())?;
            if has_prev_match && suffix == &prev_matching_suffix[..] {
                // Fast path: the same tag value found. There is no need in checking it again
                // with potentially slow match_suffix(), which may call regexp.
                add_metric_ids(metric_ids, row_ids, ids);
                continue;
            }
            // Slow path: need match_suffix() call.
            // Assume that it needs 10x more time than a single metric scan iteration.
            budget.loops += 10 * tf.match_cost as i64;
            if tf.match_suffix(suffix).with_context(|| {
                format!("error when matching {} against suffix {}", Positive(tf), quote_bytes(suffix))
            })? {
                has_prev_match = true;
                prev_matching_suffix.clear();
                prev_matching_suffix.extend_from_slice(suffix);
                add_metric_ids(metric_ids, row_ids, ids);
                continue;
            }
            has_prev_match = false;
            if row_ids.len() < MAX_METRIC_IDS_PER_ROW / 2 {
                // If the current row contains non-full metricIDs list,
                // then it is likely the next row contains the next tag value.
                // So skip seeking for the next tag value, since it will be slower than just next_item() call.
                continue;
            }
            // Optimization: skip all the metricIDs for the given tag value.
            // The last char of the row prefix is the tag separator.
            // Just increment it in order to jump to the next tag value.
            set_key(kb, &[prefix, &suffix[..n], &[TAG_SEPARATOR_CHAR + 1]]);
            ts.seek(kb);
            // Assume that a seek cost is equivalent to 1000 ordinary loops.
            budget.loops += 1000;
        }
        Ok(())
    }

    fn seek_or_suffixes(
        &mut self,
        ctx: CancelCheck<'_>,
        tf: &TagFilter,
        prefix: &[u8],
        metric_ids: &mut Set,
        budget: &mut Budget,
    ) -> Result<()> {
        let Buffers { ts, kb, metric_ids: ids, .. } = &mut *self.b;
        for or_suffix in &tf.or_suffixes {
            set_key(kb, &[prefix, or_suffix, &[TAG_SEPARATOR_CHAR]]);
            let mut pace_limiter = PaceLimiter::fast(ctx);
            ts.seek(kb);
            while metric_ids.len() < budget.max_metrics
                && ts
                    .next_item()
                    .with_context(|| format!("error when searching for tag filter prefix {}", quote_bytes(kb)))?
            {
                pace_limiter.check()?;
                let item = ts.item();
                let Some(tail) = item.strip_prefix(&kb[..]) else { break };
                let row_ids = MetricIds::new(item, tail)?;
                budget.add_row(row_ids.len())?;
                add_metric_ids(metric_ids, row_ids, ids);
            }
            if metric_ids.len() >= budget.max_metrics {
                return Ok(());
            }
        }
        Ok(())
    }

    /// Returns ids of all the series for the given `date`. It stops as soon as `max_metrics` ids are found.
    pub(super) fn get_metric_ids_for_date(
        &mut self,
        ctx: CancelCheck<'_>,
        date: u64,
        max_metrics: usize,
    ) -> Result<Set> {
        // Extract all the metricIDs from (date, __name__=value)->metricIDs entries.
        let Buffers { ts, kb, metric_ids: ids, .. } = &mut *self.b;
        kb.clear();
        marshal_common_prefix_for_date(kb, self.tenant, date);
        kb.push(TAG_SEPARATOR_CHAR);
        let mut metric_ids = Set::default();
        let mut pace_limiter = PaceLimiter::fast(ctx);
        ts.seek(kb);
        while ts
            .next_item()
            .with_context(|| format!("error when searching for all metricIDs by prefix {}", quote_bytes(kb)))?
        {
            pace_limiter.check()?;
            let item = ts.item();
            let Some(tail) = item.strip_prefix(&kb[..]) else { break };
            let n = find_separator(tail);
            ensure!(
                n.is_some(),
                "invalid tag->metricIDs line {}: cannot find tagSeparatorChar {TAG_SEPARATOR_CHAR}",
                quote_bytes(item)
            );
            let row_ids = MetricIds::new(item, &tail[n.map_or(0, |n| n + 1)..])?;
            add_metric_ids(&mut metric_ids, row_ids, ids);
            if metric_ids.len() >= max_metrics {
                break;
            }
        }
        Ok(metric_ids)
    }

    pub(super) fn get_loops_stats(&mut self, date: u64, tf: &TagFilter) -> LoopsStats {
        self.set_loops_cache_key(date, tf);
        let Buffers { kb, value, .. } = &mut *self.b;
        value.clear();
        self.db.loops_per_date_tag_filter_cache.get(value, kb);
        let ([loops, filter_loops, timestamp], []) = value.as_chunks() else {
            return LoopsStats::default();
        };
        LoopsStats {
            loops: i64::from_be_bytes(*loops),
            filter_loops: i64::from_be_bytes(*filter_loops),
            timestamp: u64::from_be_bytes(*timestamp),
        }
    }

    pub(super) fn store_loops_stats(&mut self, date: u64, tf: &TagFilter, loops: i64, filter_loops: i64) {
        self.set_loops_cache_key(date, tf);
        let Buffers { kb, value, .. } = &mut *self.b;
        set_key(value, &[&loops.to_be_bytes(), &filter_loops.to_be_bytes(), &clock::now_secs().to_be_bytes()]);
        self.db.loops_per_date_tag_filter_cache.set(kb, value);
    }

    fn set_loops_cache_key(&mut self, date: u64, tf: &TagFilter) {
        let kb = &mut self.b.kb;
        set_key(kb, &[self.db.name.as_bytes(), &date.to_be_bytes(), &self.tenant.to_be_bytes()]);
        tf.marshal(kb);
    }
}
