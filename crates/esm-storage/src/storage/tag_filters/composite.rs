//! Conversion of tag filters to composite filters on (metric name, tag).
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use esm_runtime::panicf;

use super::{GRAPHITE_TAG_KEY, TagFilter, TagFilters};
use crate::storage::index_key::{GRAPHITE_REVERSE_TAG_KEY, marshal_composite_tag_key};
use crate::storage::quote::quote_bytes;

pub static COMPOSITE_FILTER_SUCCESS_CONVERSIONS: AtomicU64 = AtomicU64::new(0);
pub static COMPOSITE_FILTER_MISSING_CONVERSIONS: AtomicU64 = AtomicU64::new(0);

/// Returns the metric name if all the `tfss` contain a filter on it.
pub fn get_common_metric_name_for_tag_filterss(tfss: &[Arc<TagFilters>]) -> Option<&[u8]> {
    let (first, rest) = tfss.split_first()?;
    let name = get_metric_name_filter(first);
    if rest.iter().all(|tfs| get_metric_name_filter(tfs) == name) { name } else { None }
}

fn get_metric_name_filter(tfs: &TagFilters) -> Option<&[u8]> {
    tfs.tfs.iter().find(|tf| tf.key.is_empty() && !tf.is_negative && !tf.is_regexp).map(|tf| &tf.value[..])
}

/// Converts `tfss` to composite filters.
///
/// This converts `foo{bar="baz",x=~"a.+"}` to `{foo=bar="baz",foo=x=~"a.+"}` filter.
pub fn convert_to_composite_tag_filterss(tfss: &[Arc<TagFilters>]) -> Vec<Arc<TagFilters>> {
    tfss.iter()
        .flat_map(|tfs| match convert_to_composite_tag_filters(tfs) {
            Some(converted) => {
                COMPOSITE_FILTER_SUCCESS_CONVERSIONS.fetch_add(1, Ordering::Relaxed);
                converted
            }
            None => {
                COMPOSITE_FILTER_MISSING_CONVERSIONS.fetch_add(1, Ordering::Relaxed);
                vec![Arc::clone(tfs)]
            }
        })
        .collect()
}

/// Returns `None` if `tfs` cannot be converted.
fn convert_to_composite_tag_filters(tfs: &TagFilters) -> Option<Vec<Arc<TagFilters>>> {
    // Search for filters on metric name, which will be used for creating composite filters.
    let mut names: Vec<&[u8]> = Vec::new();
    let mut name_prefix: &[u8] = &[];
    let mut has_positive_filter = false;
    for tf in &tfs.tfs {
        if !tf.key.is_empty() {
            has_positive_filter |= !tf.is_negative && !tf.is_empty_match;
        } else if !tf.is_negative && !tf.is_regexp {
            names = vec![&tf.value];
        } else if !tf.is_negative && !tf.or_suffixes.is_empty() {
            // Split the filter {__name__=~"name1|...|nameN", other_filters}
            // into name1{other_filters}, ..., nameN{other_filters}
            // and generate composite filters for each of them.
            // This overrides the previous filters on metric name.
            names = tf.or_suffixes.iter().map(Vec::as_slice).collect();
            name_prefix = &tf.regexp_prefix;
        }
    }
    // If tfs have no filters on __name__ or have no non-negative filters,
    // then it is impossible to construct composite tag filter.
    // See https://github.com/VictoriaMetrics/VictoriaMetrics/issues/2238
    if names.is_empty() || !has_positive_filter {
        return None;
    }
    // Create composite filters for the found names.
    names.into_iter().map(|name| create_composite_tag_filters(tfs, name_prefix, name).map(Arc::new)).collect()
}

/// Returns `None` if there are no composite filters in the result.
fn create_composite_tag_filters(tfs: &TagFilters, name_prefix: &[u8], name: &[u8]) -> Option<TagFilters> {
    let mut has_composite_filters = false;
    let mut result = TagFilters::new(tfs.tenant);
    for tf in &tfs.tfs {
        if tf.key.is_empty() {
            // Skip the filter if it is used as a prefix in composite filters. Leave the others as is:
            // negative filters, regexps which don't match the current name, and filters on another name.
            let is_used = if tf.is_regexp { tf.or_suffixes.iter().any(|s| s == name) } else { tf.value == name };
            if tf.is_negative || !is_used {
                result.tfs.push(tf.clone());
            }
            continue;
        }
        if tf.key == GRAPHITE_TAG_KEY || tf.key == GRAPHITE_REVERSE_TAG_KEY {
            // Leave as is Graphite filters, since they cannot be used for building composite filter.
            result.tfs.push(tf.clone());
            continue;
        }
        // Create composite filter on (name, tf)
        let mut composite_key = Vec::new();
        marshal_composite_tag_key(&mut composite_key, &[name_prefix, name].concat(), &tf.key);
        let composite = TagFilter::new(&tfs.common_prefix, &composite_key, &tf.value, tf.is_negative, tf.is_regexp);
        result.tfs.push(composite.unwrap_or_else(|e| {
            panicf!(
                "BUG: unexpected error when creating composite tag filter for name={} and key={}: {e:#}",
                quote_bytes(name),
                quote_bytes(&tf.key)
            )
        }));
        has_composite_filters = true;
    }
    has_composite_filters.then_some(result)
}
