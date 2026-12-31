//! What differs between the single-node server and the cluster version.
//!
//! The package `esselect` compiles the files of this crate which both versions share. It has its own `product.rs`, `router/`, and the parts
//! of `netstorage` which depend on where the data comes from.
use anyhow::Result;
use esm_promql::product::PartialResponse;
use esm_promql::promql::rollup_result_cache::reset_rollup_result_cache;
use esm_runtime::{flag, flagutil};

flag!(pub(crate) DELETE_AUTH_KEY: flagutil::Password, "deleteAuthKey", flagutil::Password::new("deleteAuthKey"),
    "authKey for metrics' deletion via /api/v1/admin/tsdb/delete_series and /tags/delSeries. It could be passed via authKey query arg. It overrides -httpAuth.*");
flag!(pub(crate) RESET_CACHE_AUTH_KEY: flagutil::Password, "search.resetCacheAuthKey", flagutil::Password::new("search.resetCacheAuthKey"),
    "Optional authKey for resetting rollup cache via /internal/resetRollupResultCache call. It could be passed via authKey query arg. It overrides -httpAuth.*");
flag!(pub(crate) VMALERT_PROXY_URL: String, "vmalert.proxyURL", String::new(),
    "Optional URL for proxying requests to esmalert. For example, if -vmalert.proxyURL=http://esmalert:8880 , then alerting API requests such as /api/v1/rules from Grafana will be proxied to http://esmalert:8880/api/v1/rules . See https://docs.victoriametrics.com/victoriametrics/single-server-victoriametrics/#vmalert");

/// The response to requests for vmalert if `-vmalert.proxyURL` isn't set.
pub(crate) const NO_VMALERT_RESPONSE: &str = r#"{"status":"error","msg":"the '-vmalert.proxyURL' command-line must be configured; see https://docs.victoriametrics.com/victoriametrics/single-server-victoriametrics/#vmalert"}"#;

/// Precedes the error of a broken metric name in the response of `/api/v1/series`.
pub(crate) const BROKEN_NAME_PREFIX: &str = "";

/// The start of a successful JSON response, up to the data.
pub(crate) fn success_prefix(_: &PartialResponse) -> &'static str {
    r#"{"status":"success","data":"#
}

/// Fails if the response of `/federate` would be incomplete.
pub(crate) fn check_federated(_: &PartialResponse) -> Result<()> {
    Ok(())
}

/// The limit on the series of a query. Zero lets the storage use `-search.maxUniqueTimeseries`.
pub(crate) fn max_series_per_query() -> usize {
    0
}

/// Drops the cached results after series have been deleted.
pub(crate) fn reset_caches_after_delete() {
    reset_rollup_result_cache();
}
