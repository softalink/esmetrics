//! Matching of metric names against tag filters.
use std::borrow::Cow;

use anyhow::{Context, Result};
use esm_runtime::panicf;

use crate::storage::index_key::{GRAPHITE_REVERSE_TAG_KEY, TAG_SEPARATOR_CHAR, unmarshal_composite_tag_key};
use crate::storage::metric_name::MarshaledMetricName;
use crate::storage::quote::quote_bytes;
use crate::storage::tag_filters::{GRAPHITE_TAG_KEY, TagFilter};
use crate::tenant::Tenant;

/// Converts composite filters to regular ones, since metric names don't contain composite tags.
///
/// `common_prefix` is the prefix of the filters.
pub(super) fn remove_composite_tag_filters<'a>(tfs: &[&'a TagFilter], common_prefix: &[u8]) -> Vec<Cow<'a, TagFilter>> {
    let new_filter = |key: &[u8], value: &[u8], is_negative, is_regexp| {
        TagFilter::new(common_prefix, key, value, is_negative, is_regexp).unwrap_or_else(|e| {
            panicf!("BUG: cannot initialize {{{}={}}} filter: {e:#}", quote_bytes(key), quote_bytes(value))
        })
    };
    let mut metric_name = None;
    let mut result = Vec::with_capacity(tfs.len() + 1);
    for &tf in tfs {
        if !tf.is_composite() {
            result.push(Cow::Borrowed(tf));
            continue;
        }
        let (name, key) = unmarshal_composite_tag_key(&tf.key)
            .unwrap_or_else(|e| panicf!("BUG: cannot unmarshal composite tag key: {e:#}"));
        metric_name = Some(name);
        result.push(Cow::Owned(new_filter(key, &tf.value, tf.is_negative, tf.is_regexp)));
    }
    if let Some(name) = metric_name {
        result.push(Cow::Owned(new_filter(&[], name, false, false)));
    }
    result
}

/// Returns true if the marshaled `metric_name` matches all the `tfs`.
///
/// It moves the failed filter to the start of `tfs`. This should reduce the amount of useless work for the next name.
pub(crate) fn match_tag_filters(metric_name: &[u8], tfs: &mut [Cow<'_, TagFilter>]) -> Result<bool> {
    let mn = MarshaledMetricName::new(metric_name)
        .unwrap_or_else(|e| panicf!("FATAL: cannot unmarshal metricName {}: {e:#}", quote_bytes(metric_name)));
    for i in 0..tfs.len() {
        let tf = &*tfs[i];
        let is_match = match_tag_filter(&mn, tf)
            .with_context(|| format!("cannot match {} with tagFilter {tf}", quote_bytes(metric_name)))?;
        if !is_match {
            tfs.swap(0, i);
            return Ok(false);
        }
    }
    Ok(true)
}

fn match_tag_filter(mn: &MarshaledMetricName<'_>, tf: &TagFilter) -> Result<bool> {
    if tf.key == GRAPHITE_REVERSE_TAG_KEY {
        // Skip artificial tag filter for Graphite-like metric names with dots,
        // since the name doesn't contain the corresponding tag.
        return Ok(true);
    }
    // The filter prefix consists of a namespace, the tenant, the escaped key with the separator, and the start of the value.
    // The rest of the row is matched by match_suffix().
    let (tenant, prefix) = tf.prefix[1..].split_at(Tenant::SIZE);
    let key_len = prefix.iter().position(|&ch| ch == TAG_SEPARATOR_CHAR).context("missing tag key in the filter")?;
    let (key, value_prefix) = (&prefix[..key_len], &prefix[key_len + 1..]);

    // The value with the trailing separator.
    let value = if tf.key.is_empty() || tf.key == GRAPHITE_TAG_KEY {
        Some(mn.group)
    } else {
        mn.tags().find(|tag| tag.key() == key).map(|tag| &tag.raw[key_len + 1..])
    };
    let Some(value) = value else {
        // The tag is missing. Such a metric matches the following filters:
        //
        // - a positive empty-match filter, i.e. {non_existing_tag_key=~"foobar|"}
        // - a negative filter which doesn't match empty string, i.e. {non_existing_tag_key!="foobar"}
        //
        // Note that the filter `{non_existing_tag_key!~"|foobar"}` shouldn't match anything,
        // since it is expected that it matches non-empty `non_existing_tag_key`.
        // See https://github.com/VictoriaMetrics/VictoriaMetrics/issues/546 and
        // https://github.com/VictoriaMetrics/VictoriaMetrics/issues/2255 for details.
        return Ok(tf.is_negative != tf.is_empty_match);
    };
    let is_match = match value.strip_prefix(value_prefix) {
        Some(suffix) if tenant == mn.tenant.to_be_bytes() => tf.match_suffix(suffix)?,
        _ => false,
    };
    Ok(is_match != tf.is_negative)
}

#[cfg(test)]
mod tests;
