//! What differs between the single-node server and the cluster version.
//!
//! The package `esm-graphite-cluster` compiles the other files of this crate with its own `product.rs`, so both files must provide the
//! same items.
use esm_promql::product::PartialResponse;

use crate::graphite::request_duration;

request_duration!(METRICS_FIND_DURATION, "/metrics/find");
request_duration!(METRICS_EXPAND_DURATION, "/metrics/expand");
request_duration!(METRICS_INDEX_DURATION, "/metrics/index.json");

/// The limit on the suffixes returned by a search. Zero lets the storage use `-search.maxTagValueSuffixesPerSearch`.
pub(crate) fn max_tag_value_suffixes() -> usize {
    0
}

/// The field of the response of `/tags/<tag_name>` which tells that some values may be missing.
pub(crate) fn partial_field(_: &PartialResponse) -> &'static str {
    ""
}
