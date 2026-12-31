//! Parsing of retentions and conversion of metrics.
use std::collections::BTreeMap;

use anyhow::{Context, Result, anyhow, bail};
use esm_protocol::promrelabel::{sanitize_label_name, sanitize_metric_name};
use esm_util::timeutil::parse_go_duration;

use super::{Metric, Retention, RetentionMeta, TimeRange};

const NANOS_PER_MSEC: i64 = 1_000_000;
const NANOS_PER_HOUR: i64 = 3600 * 1000 * NANOS_PER_MSEC;

/// Converts a duration to nanoseconds.
///
/// Go doesn't support years, weeks and days, because they aren't consistent ranges. But OpenTSDB does, so they are
/// converted under reasonable assumptions.
fn convert_duration(duration: &str) -> Result<i64> {
    for (suffix, hours) in [("y", 365 * 24), ("w", 7 * 24), ("d", 24)] {
        if let Some(n) = duration.strip_suffix(suffix) {
            let nanos = n.parse::<i64>().ok().and_then(|n| n.checked_mul(hours)?.checked_mul(NANOS_PER_HOUR));
            return nanos.ok_or_else(|| anyhow!("invalid time range: {duration:?}"));
        }
    }
    if !duration.ends_with(['h', 'm', 's']) {
        bail!("invalid time duration string: {duration:?}");
    }
    parse_go_duration(duration).map_err(|_| anyhow!("invalid time range: {duration:?}"))
}

/// Converts an incoming retention string like `sum-1m-avg:1h:30d` into the component parts. The time ranges are in
/// milliseconds if OpenTSDB uses them, and in seconds otherwise.
pub fn convert_retention(retention: &str, offset: i64, msec_time: bool) -> Result<Retention> {
    let chunks: Vec<&str> = retention.split(':').collect();
    let [aggregation, row, ttl] = chunks[..] else { bail!("invalid retention string: {retention:?}") };
    let to_units = |nanos: i64| nanos / NANOS_PER_MSEC / if msec_time { 1 } else { 1000 };

    let query_range = convert_duration(ttl)
        .with_context(|| format!("invalid ttl (second order) duration string: {ttl:?}"))
        .map(to_units)?;
    if query_range <= 0 {
        bail!("ttl {ttl:?} resolves to non-positive query range {query_range}; use a larger duration");
    }
    // bump by the offset so we don't look at empty ranges any time offset > ttl
    let query_length = query_range.saturating_add(offset);

    let aggregates: Vec<&str> = aggregation.split('-').collect();
    let [first_order, agg_time, second_order] = aggregates[..] else {
        bail!("invalid aggregation string: {aggregation:?}")
    };
    let agg_length = convert_duration(agg_time)
        .with_context(|| format!("invalid aggregation time duration string: {agg_time:?}"))
        .map(to_units)?;
    let row_length = convert_duration(row)
        .with_context(|| format!("invalid row length (first order) duration string: {row:?}"))
        .map(to_units)?;

    // Each individual query sent to OpenTSDB must be large enough to ensure that no single query requests essentially
    // no data. So its size depends on the bigger one of the row size and the range of data per point.
    let Some(ranges) = query_range.checked_div(row_length.max(agg_length).saturating_mul(4)) else {
        // Go panics here.
        bail!("the row length and the aggregation time of retention {retention:?} are too small");
    };
    let query_size = if ranges == 0 { query_range } else { query_range / ranges };
    if query_size <= 0 {
        bail!("computed non-positive querySize={query_size} for retention {retention:?}; check parameters");
    }
    let mut query_ranges = Vec::new();
    let mut i = offset;
    while i <= query_length {
        let next = i.saturating_add(query_size);
        query_ranges.push(TimeRange { start: next, end: i });
        if next == i64::MAX {
            break;
        }
        i = next;
    }
    let meta = RetentionMeta {
        first_order: first_order.to_owned(),
        second_order: second_order.to_owned(),
        agg_time: agg_time.to_owned(),
    };
    Ok(Retention { meta, query_ranges })
}

/// Ensures any incoming data from OpenTSDB matches the Prometheus data model.
/// See <https://prometheus.io/docs/concepts/data_model>
pub fn modify_data(msg: Metric, normalize: bool) -> Result<Metric> {
    // if the metric name has invalid characters, the data model says to drop it
    if !msg.metric.starts_with(|c: char| c.is_ascii_alphabetic()) {
        bail!("{} has a bad first character", msg.metric);
    }
    let normalized = |s: String| if normalize { s.to_lowercase() } else { s };
    let tags = msg.tags.into_iter().map(|(name, value)| (sanitize_label_name(&normalized(name)), normalized(value)));
    // tags that start with __ are considered custom stats for internal prometheus stuff, we should drop them
    let tags: BTreeMap<String, String> = tags.filter(|(name, _)| !name.starts_with("__")).collect();
    Ok(Metric { metric: sanitize_metric_name(&normalized(msg.metric)), tags, ..msg })
}

#[cfg(test)]
mod tests;
