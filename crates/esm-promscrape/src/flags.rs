//! The `-promscrape.*` flags, with Go's names, defaults and descriptions.
use std::time::Duration;

use esm_runtime::flag;
use esm_runtime::flagutil::{ArrayString, Bytes};

flag!(pub(crate) NO_STALE_MARKERS: bool, "promscrape.noStaleMarkers", false,
    "Whether to disable sending Prometheus stale markers for metrics when scrape target disappears. This option may reduce memory usage if stale markers aren't needed for your setup. This option also disables populating the scrape_series_added metric. See https://prometheus.io/docs/concepts/jobs_instances/#automatically-generated-labels-and-time-series");
flag!(pub(crate) SERIES_LIMIT_PER_TARGET: i64, "promscrape.seriesLimitPerTarget", 0,
    "Optional limit on the number of unique time series a single scrape target can expose. See https://docs.victoriametrics.com/victoriametrics/vmagent/#cardinality-limiter for more info");
flag!(pub(crate) STRICT_PARSE: bool, "promscrape.config.strictParse", true,
    "Whether to deny unsupported fields in -promscrape.config . Set to false in order to silently skip unsupported fields");
flag!(pub(crate) DRY_RUN: bool, "promscrape.config.dryRun", false,
    "Checks -promscrape.config file for errors and unsupported fields and then exits. \
     Returns non-zero exit code on parsing errors and emits these errors to stderr. \
     See also -promscrape.config.strictParse command-line flag. \
     Pass -loggerLevel=ERROR if you don't need to see info messages in the output.");
flag!(pub(crate) DROP_ORIGINAL_LABELS: bool, "promscrape.dropOriginalLabels", false,
    "Whether to drop original labels for scrape targets at /targets and /api/v1/targets pages. \
     This may be needed for reducing memory usage when original labels for big number of scrape targets occupy big amounts of memory. \
     Note that this reduces debuggability for improper per-target relabeling configs");
flag!(pub(crate) CLUSTER_MEMBERS_COUNT: i64, "promscrape.cluster.membersCount", 1,
    "The number of members in a cluster of scrapers. \
     Each member must have a unique -promscrape.cluster.memberNum in the range 0 ... promscrape.cluster.membersCount-1 . \
     Each member then scrapes roughly 1/N of all the targets. By default, cluster scraping is disabled, i.e. a single scraper scrapes all the targets. \
     See https://docs.victoriametrics.com/victoriametrics/vmagent/#scraping-big-number-of-targets for more info");
flag!(pub(crate) CLUSTER_MEMBER_NUM: String, "promscrape.cluster.memberNum", "0".to_owned(),
    "The number of esmagent instance in the cluster of scrapers. \
     It must be a unique value in the range 0 ... promscrape.cluster.membersCount-1 across scrapers in the cluster. \
     Can be specified as pod name of Kubernetes StatefulSet - pod-name-Num, where Num is a numeric part of pod name. \
     See also -promscrape.cluster.memberLabel . See https://docs.victoriametrics.com/victoriametrics/vmagent/#scraping-big-number-of-targets for more info");
flag!(pub(crate) CLUSTER_MEMBER_LABEL: String, "promscrape.cluster.memberLabel", String::new(),
    "If non-empty, then the label with this name and the -promscrape.cluster.memberNum value \
     is added to all the scraped metrics. See https://docs.victoriametrics.com/victoriametrics/vmagent/#scraping-big-number-of-targets for more info");
flag!(pub(crate) CLUSTER_MEMBER_URL_TEMPLATE: String, "promscrape.cluster.memberURLTemplate", String::new(),
    "An optional template for URL to access esmagent instance with the given -promscrape.cluster.memberNum value. \
     Every %d occurrence in the template is substituted with -promscrape.cluster.memberNum at urls to esmagent instances responsible for scraping the given target \
     at /service-discovery page. For example -promscrape.cluster.memberURLTemplate='http://esmagent-%d:8429/targets'. \
     See https://docs.victoriametrics.com/victoriametrics/vmagent/#scraping-big-number-of-targets for more details");
flag!(pub(crate) CLUSTER_SHARD_BY_LABELS: ArrayString, "promscrape.cluster.shardByLabels", ArrayString::default(),
    "Optional list of target labels, which will be used for sharding targets among cluster members \
     if -promscrape.cluster.membersCount is greater than 1. If none of the specified labels are found in a target, then all the target labels will be used for sharding. \
     See https://docs.victoriametrics.com/victoriametrics/vmagent/#scraping-big-number-of-targets for more info");
flag!(pub(crate) CLUSTER_REPLICATION_FACTOR: i64, "promscrape.cluster.replicationFactor", 1,
    "The number of members in the cluster, which scrape the same targets. \
     If the replication factor is greater than 1, then the deduplication must be enabled at remote storage side. \
     See https://docs.victoriametrics.com/victoriametrics/vmagent/#scraping-big-number-of-targets for more info");
flag!(pub(crate) CLUSTER_NAME: String, "promscrape.cluster.name", String::new(),
    "Optional name of the cluster. If multiple esmagent clusters scrape the same targets, \
     then each cluster must have unique name in order to properly de-duplicate samples received from these clusters. \
     See https://docs.victoriametrics.com/victoriametrics/vmagent/#scraping-big-number-of-targets for more info");
flag!(pub(crate) MAX_SCRAPE_SIZE: Bytes, "promscrape.maxScrapeSize", Bytes::new(16 * 1024 * 1024),
    "The maximum size of uncompressed scrape response in bytes to process from Prometheus targets. \
     Bigger uncompressed responses are rejected. See also max_scrape_size option at https://docs.victoriametrics.com/victoriametrics/sd_configs/#scrape_configs");

flag!(pub(crate) SUPPRESS_SCRAPE_ERRORS: bool, "promscrape.suppressScrapeErrors", false,
    "Whether to suppress scrape errors logging. \
     The last error for each target is always available at '/targets' page even if scrape errors logging is suppressed. \
     See also -promscrape.suppressScrapeErrorsDelay");
flag!(pub(crate) SUPPRESS_SCRAPE_ERRORS_DELAY: Duration, "promscrape.suppressScrapeErrorsDelay", Duration::ZERO,
    "The delay for suppressing repeated scrape errors logging per each scrape targets. \
     This may be used for reducing the number of log lines related to scrape errors. See also -promscrape.suppressScrapeErrors");
flag!(pub(crate) MIN_RESPONSE_SIZE_FOR_STREAM_PARSE: Bytes, "promscrape.minResponseSizeForStreamParse", Bytes::new(1_000_000),
    "The minimum target response size for automatic switching to stream parsing mode, which can reduce memory usage. See https://docs.victoriametrics.com/victoriametrics/vmagent/#stream-parsing-mode");
flag!(pub(crate) MAX_PARSE_ERRORS_PER_SCRAPE: i64, "promscrape.maxParseErrorsPerScrape", 20,
    "The maximum number of parse errors to log per each scrape of a target. \
     The number of suppressed parse errors is logged after the scrape. Zero or negative value disables the limit. See also -promscrape.suppressScrapeErrors");
flag!(pub(crate) NORMALIZE_LE_AND_QUANTILE_LABELS: bool, "promscrape.normalizeLeAndQuantileLabels", false,
    "Whether to normalize values of 'le' and 'quantile' labels in scraped metrics \
     to the float format used by Prometheus 3. For example, le=\"1\" becomes le=\"1.0\". \
     See https://docs.victoriametrics.com/victoriametrics/vmagent/#normalizing-le-and-quantile-label-values");

flag!(pub(crate) MAX_RESPONSE_HEADERS_SIZE: Bytes, "promscrape.maxResponseHeadersSize", Bytes::new(4096),
    "The maximum size of http response headers from Prometheus scrape targets");
flag!(pub(crate) DISABLE_COMPRESSION: bool, "promscrape.disableCompression", false,
    "Whether to disable sending 'Accept-Encoding: gzip' request headers to all the scrape targets. \
     This may reduce CPU usage on scrape targets at the cost of higher network bandwidth utilization. \
     It is possible to set 'disable_compression: true' individually per each 'scrape_config' section in '-promscrape.config' for fine-grained control");
flag!(pub(crate) DISABLE_KEEP_ALIVE: bool, "promscrape.disableKeepAlive", false,
    "Whether to disable HTTP keep-alive connections when scraping all the targets. \
     This may be useful when targets has no support for HTTP keep-alive connection. \
     It is possible to set 'disable_keepalive: true' individually per each 'scrape_config' section in '-promscrape.config' for fine-grained control. \
     Note that disabling HTTP keep-alive may increase load on both esmagent and scrape targets");
flag!(pub(crate) STREAM_PARSE: bool, "promscrape.streamParse", false,
    "Whether to enable stream parsing for metrics obtained from scrape targets. This may be useful \
     for reducing memory usage when millions of metrics are exposed per each scrape target. \
     It is possible to set 'stream_parse: true' individually per each 'scrape_config' section in '-promscrape.config' for fine-grained control");

flag!(pub(crate) CONFIG_CHECK_INTERVAL: Duration, "promscrape.configCheckInterval", Duration::ZERO,
    "Interval for checking for changes in -promscrape.config file. \
     By default, the checking is disabled. See how to reload -promscrape.config file at https://docs.victoriametrics.com/victoriametrics/vmagent/#configuration-update");
flag!(pub(crate) SUPPRESS_DUPLICATE_SCRAPE_TARGET_ERRORS: bool, "promscrape.suppressDuplicateScrapeTargetErrors", false,
    "Whether to suppress 'duplicate scrape target' errors; \
     see https://docs.victoriametrics.com/victoriametrics/vmagent/#troubleshooting for details");
flag!(pub(crate) PROMSCRAPE_CONFIG_FILE: String, "promscrape.config", String::new(),
    "Optional path to Prometheus config file with 'scrape_configs' section containing targets to scrape. \
     The path can point to local file and to http url. \
     See https://docs.victoriametrics.com/victoriametrics/single-server-victoriametrics/#how-to-scrape-prometheus-exporters-such-as-node-exporter for details");
flag!(pub(crate) FILE_SD_CHECK_INTERVAL: Duration, "promscrape.fileSDCheckInterval", Duration::from_secs(60),
    "Interval for checking for changes in 'file_sd_config'. \
     See https://docs.victoriametrics.com/victoriametrics/sd_configs/#file_sd_configs for details");
flag!(pub(crate) MAX_DROPPED_TARGETS: i64, "promscrape.maxDroppedTargets", 10000,
    "The maximum number of droppedTargets to show at /api/v1/targets page. \
     Increase this value if your setup drops more scrape targets during relabeling and you need investigating labels for all the dropped targets. \
     Note that the increased number of tracked dropped targets may result in increased memory usage");

/// The value for jobs without `series_limit`.
pub(crate) fn series_limit_per_target() -> i64 {
    #[cfg(test)]
    if let Some(n) = SERIES_LIMIT_PER_TARGET_OVERRIDE.get() {
        return n;
    }
    *SERIES_LIMIT_PER_TARGET.get()
}

#[cfg(test)]
thread_local! {
    static SERIES_LIMIT_PER_TARGET_OVERRIDE: std::cell::Cell<Option<i64>> = const { std::cell::Cell::new(None) };
}

/// Replaces `-promscrape.seriesLimitPerTarget` in the current thread until it is dropped.
#[cfg(test)]
pub(crate) struct SeriesLimitPerTargetOverride(());

#[cfg(test)]
impl SeriesLimitPerTargetOverride {
    pub(crate) fn set(n: i64) -> Self {
        SERIES_LIMIT_PER_TARGET_OVERRIDE.set(Some(n));
        Self(())
    }
}

#[cfg(test)]
impl Drop for SeriesLimitPerTargetOverride {
    fn drop(&mut self) {
        SERIES_LIMIT_PER_TARGET_OVERRIDE.set(None);
    }
}
