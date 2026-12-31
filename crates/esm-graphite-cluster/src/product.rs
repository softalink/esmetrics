//! What differs in the cluster version. It has the same items as `product.rs` of `esm-graphite`.
use esm_promql::product::PartialResponse;
use esm_runtime::flag;

use crate::graphite::request_duration;

flag!(MAX_TAG_VALUE_SUFFIXES: i64, "search.maxTagValueSuffixesPerSearch", 100_000,
    "The maximum number of tag value suffixes returned from /metrics/find");

request_duration!(METRICS_FIND_DURATION, "/select/{}/graphite/metrics/find");
request_duration!(METRICS_EXPAND_DURATION, "/select/{}/graphite/metrics/expand");
request_duration!(METRICS_INDEX_DURATION, "/select/{}/graphite/metrics/index.json");

/// The limit on the suffixes returned by a search. As in Go, a limit below zero is sent as zero, which stands for the limit of `vmstorage`.
pub(crate) fn max_tag_value_suffixes() -> usize {
    usize::try_from(*MAX_TAG_VALUE_SUFFIXES.get()).unwrap_or(0)
}

/// The field of the response of `/tags/<tag_name>` which tells that some values may be missing.
pub(crate) fn partial_field(partial: &PartialResponse) -> &'static str {
    if partial.is_set() { r#""is_partial":true,"# } else { "" }
}
