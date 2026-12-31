//! What differs from the single-node server. It has the same items as `product.rs` of `esm-app-select`, and the flags which only the cluster
//! version has.
use std::time::Duration;

use anyhow::{Result, bail};
use esm_promql::product::PartialResponse;
use esm_runtime::flagutil::{ArrayBool, ArrayString};
use esm_runtime::{cgroup, flag, flagutil};

pub(crate) use crate::reset_cache::reset_caches_after_delete;

flag!(pub(crate) DELETE_AUTH_KEY: flagutil::Password, "deleteAuthKey", flagutil::Password::new("deleteAuthKey"),
    "authKey for metrics' deletion via /prometheus/api/v1/admin/tsdb/delete_series and /graphite/tags/delSeries. It could be passed via authKey query arg. It overrides -httpAuth.*");
flag!(pub(crate) RESET_CACHE_AUTH_KEY: flagutil::Password, "search.resetCacheAuthKey", flagutil::Password::new("search.resetCacheAuthKey"),
    "Optional authKey for resetting rollup cache via /internal/resetRollupResultCache call. It could be passed via authKey query arg. It overrides -httpAuth.*. It'll be used when reset request is propagate to other -selectNode.");
flag!(pub(crate) VMALERT_PROXY_URL: String, "vmalert.proxyURL", String::new(),
    "Optional URL for proxying requests to esmalert. For example, if -vmalert.proxyURL=http://esmalert:8880 , then alerting API requests such as /api/v1/rules from Grafana will be proxied to http://esmalert:8880/api/v1/rules . See https://docs.victoriametrics.com/victoriametrics/cluster-victoriametrics/#vmalert");
flag!(MAX_UNIQUE_TIMESERIES: i64, "search.maxUniqueTimeseries", 0,
    "The maximum number of unique time series the storage can return for a request to the /api/v1/query or /api/v1/query_range API. In cluster version the limit applies to each esstorage node separately. The effective limitation will be capped by the explicitly set corresponding value `-search.maxUniqueTimeseries` on esstorage or esmetrics side. This option allows limiting memory usage");
flag!(pub(crate) DENY_PARTIAL_RESPONSE: bool, "search.denyPartialResponse", false,
    "Whether to deny partial responses if a part of -storageNode instances fail to perform queries; this trades availability over consistency; see also -search.maxQueryDuration");
flag!(pub(crate) HTTP_LISTEN_ADDRS: ArrayString, "httpListenAddr", ArrayString::default(),
    "Address to listen for incoming http requests. See also -httpListenAddr.useProxyProtocol. Use unix:/path/to/socket to listen on Unix domain socket. Note that -tls and -httpListenAddr.useProxyProtocol cannot be used with Unix sockets");
flag!(pub(crate) USE_PROXY_PROTOCOL: ArrayBool, "httpListenAddr.useProxyProtocol", ArrayBool::default(),
    "Whether to use proxy protocol for connections accepted at the given -httpListenAddr . See https://www.haproxy.org/download/1.8/doc/proxy-protocol.txt . With enabled proxy protocol http server cannot serve regular /metrics endpoint. Use -pushmetrics.url for metrics pushing");
flag!(pub(crate) CACHE_DATA_PATH: String, "cacheDataPath", String::new(),
    "Path to directory for cache files and temporary query results. By default, the cache won't be persisted, and temporary query results will be placed under /tmp/searchResults. If set, the cache will be persisted under cacheDataPath/rollupResult, and temporary query results will be placed under cacheDataPath/tmp/searchResults.");
flag!(pub(crate) MAX_CONCURRENT_REQUESTS: i64, "search.maxConcurrentRequests", 2 * cgroup::available_cpus() as i64,
    "The maximum number of concurrent search requests. It shouldn't be high, since a single request can saturate all the CPU cores, while many concurrently executed requests may require high amounts of memory. See also -search.maxQueueDuration and -search.maxMemoryPerQuery",
    hint = "2*cgroup.AvailableCPUs()");
flag!(pub(crate) MAX_QUEUE_DURATION: Duration, "search.maxQueueDuration", Duration::from_secs(10),
    "The maximum time the request waits for execution when -search.maxConcurrentRequests limit is reached; see also -search.maxQueryDuration");
flag!(pub(crate) MIN_SCRAPE_INTERVAL: Duration, "dedup.minScrapeInterval", Duration::ZERO,
    "Leave only the last sample in every time series per each discrete interval equal to -dedup.minScrapeInterval > 0. See https://docs.victoriametrics.com/victoriametrics/single-server-victoriametrics/#deduplication for details");
flag!(pub(crate) STORAGE_NODES: ArrayString, "storageNode", ArrayString::default(),
    "Comma-separated addresses of esstorage nodes; usage: -storageNode=esstorage-host1,...,esstorage-hostN . Enterprise version of VictoriaMetrics supports automatic discovery of esstorage addresses via DNS SRV records. For example, -storageNode=srv+esstorage.addrs . See https://docs.victoriametrics.com/victoriametrics/cluster-victoriametrics/#automatic-vmstorage-discovery");
flag!(pub(crate) CLUSTERNATIVE_LISTEN_ADDR: String, "clusternativeListenAddr", String::new(),
    "TCP address to listen for requests from other esselect nodes in multi-level cluster setup. See https://docs.victoriametrics.com/victoriametrics/cluster-victoriametrics/#multi-level-cluster-setup . Usually :8401 should be set to match default esstorage port for esselect. Disabled work if empty");
flag!(pub(crate) ENABLE_MULTITENANCY_VIA_HEADERS: bool, "enableMultitenancyViaHeaders", true,
    "Enables multitenancy via HTTP headers. See https://docs.victoriametrics.com/victoriametrics/cluster-victoriametrics/#multitenancy-via-headers");

/// The response to requests for vmalert if `-vmalert.proxyURL` isn't set.
pub(crate) const NO_VMALERT_RESPONSE: &str = r#"{"status":"error","msg":"the '-vmalert.proxyURL' command-line must be configured; see https://docs.victoriametrics.com/victoriametrics/cluster-victoriametrics/#vmalert"}"#;

/// Precedes the error of a broken metric name in the response of `/api/v1/series`.
pub(crate) const BROKEN_NAME_PREFIX: &str = "cannot unmarshal metricName: ";

/// The start of a successful JSON response, up to the data.
pub(crate) fn success_prefix(partial: &PartialResponse) -> &'static str {
    if partial.is_set() {
        r#"{"status":"success","isPartial":true,"data":"#
    } else {
        r#"{"status":"success","isPartial":false,"data":"#
    }
}

/// Fails if the response of `/federate` would be incomplete.
pub(crate) fn check_federated(partial: &PartialResponse) -> Result<()> {
    if partial.is_set() {
        bail!("cannot export federated metrics, because some of vmstorage nodes are unavailable");
    }
    Ok(())
}

/// The limit on the series of a query. Zero stands for the limit of `vmstorage`.
pub(crate) fn max_series_per_query() -> usize {
    usize::try_from(*MAX_UNIQUE_TIMESERIES.get()).unwrap_or(0)
}
