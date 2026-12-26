//! The flags of `app/vmstorage`.
use std::time::Duration;

use vm_runtime::flag;
use vm_runtime::flagutil::{Bytes, FlagValue, Password, RetentionDuration};
use vm_runtime::gofmt::format_duration;

/// A `time.Duration` flag which accepts negative values.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct SignedDuration {
    pub(crate) negative: bool,
    pub(crate) abs: Duration,
}

impl SignedDuration {
    /// Whole seconds, truncated towards zero.
    pub(crate) fn as_secs_i64(&self) -> i64 {
        let secs = i64::try_from(self.abs.as_secs()).unwrap_or(i64::MAX);
        if self.negative { -secs } else { secs }
    }
}

impl FlagValue for SignedDuration {
    const TYPE_NAME: &'static str = "duration";
    const ZERO_STRING: Option<&'static str> = Some("0s");

    fn parse(s: &str) -> Result<Self, String> {
        let (negative, magnitude) = match s.strip_prefix('-') {
            Some(rest) if !rest.starts_with(['+', '-']) => (true, rest),
            _ => (false, s),
        };
        let abs = <Duration as FlagValue>::parse(magnitude)?;
        Ok(Self { negative: negative && !abs.is_zero(), abs })
    }

    fn to_flag_string(&self) -> String {
        let sign = if self.negative { "-" } else { "" };
        format!("{sign}{}", format_duration(self.abs))
    }
}

flag!(pub(crate) STORAGE_DATA_PATH: String, "storageDataPath", "victoria-metrics-data".to_owned(),
    "Path to storage data");
flag!(pub(crate) RETENTION_PERIOD: RetentionDuration, "retentionPeriod", RetentionDuration::new("1M"),
    "Data with timestamps outside the retentionPeriod is automatically deleted. The minimum retentionPeriod is 24h or 1d. \
     See https://docs.victoriametrics.com/victoriametrics/single-server-victoriametrics/#retention. See also -retentionFilter");
flag!(pub(crate) FUTURE_RETENTION: RetentionDuration, "futureRetention", RetentionDuration::new("2d"),
    "Data with timestamps bigger than now+futureRetention is automatically deleted. \
     The minimum futureRetention is 2 days. See https://docs.victoriametrics.com/victoriametrics/single-server-victoriametrics/#retention");
flag!(pub(crate) MAX_BACKFILL_AGE: RetentionDuration, "maxBackfillAge", RetentionDuration::new("0"),
    "The maximum allowed age for the ingested samples with historical timestamps. \
     Samples with timestamps older than now-maxBackfillAge are rejected during data ingestion. \
     By default, or when set to 0, -maxBackfillAge equals to -retentionPeriod, e.g. it is unlimited within the configured retention. \
     This can be useful for limiting ingestion of historical samples, for example, when older data has been moved to another storage tier. \
     See https://docs.victoriametrics.com/victoriametrics/single-server-victoriametrics/#retention");
flag!(pub(crate) VMSELECT_ADDR: String, "vmselectAddr", String::new(),
    "TCP address to listen for incoming connections from vmselect. \
     When set, the node will be able to accept cluster-native vmselect RPC requests as if it were vmstorage. \
     The tenant ID assigned to this node's data is controlled by -accountID and -projectID flags. \
     See https://docs.victoriametrics.com/victoriametrics/single-server-victoriametrics/#multi-tenancy");
flag!(pub(crate) RPC_DISABLE_COMPRESSION: bool, "rpc.disableCompression", false,
    "Whether to disable compression of the data sent from vmstorage to vmselect. \
     This reduces CPU usage at the cost of higher network bandwidth usage");
flag!(pub(crate) SNAPSHOT_AUTH_KEY: Password, "snapshotAuthKey", Password::new("snapshotAuthKey"),
    "authKey, which must be passed in query string to /snapshot* pages. It overrides -httpAuth.*");
flag!(pub(crate) FORCE_MERGE_AUTH_KEY: Password, "forceMergeAuthKey", Password::new("forceMergeAuthKey"),
    "authKey, which must be passed in query string to /internal/force_merge pages. It overrides -httpAuth.*");
flag!(pub(crate) FORCE_FLUSH_AUTH_KEY: Password, "forceFlushAuthKey", Password::new("forceFlushAuthKey"),
    "authKey, which must be passed in query string to /internal/force_flush pages. It overrides -httpAuth.*");

flag!(SNAPSHOT_CREATE_TIMEOUT: Duration, "snapshotCreateTimeout", Duration::ZERO,
    "Deprecated: this flag does nothing");
flag!(FINAL_MERGE_DELAY: Duration, "finalMergeDelay", Duration::ZERO, "Deprecated: this flag does nothing");
flag!(BIG_MERGE_CONCURRENCY: i64, "bigMergeConcurrency", 0, "Deprecated: this flag does nothing");
flag!(SMALL_MERGE_CONCURRENCY: i64, "smallMergeConcurrency", 0, "Deprecated: this flag does nothing");

flag!(pub(crate) RETENTION_TIMEZONE_OFFSET: SignedDuration, "retentionTimezoneOffset", SignedDuration::default(),
    "The offset for performing indexdb rotation. \
     If set to 0, then the indexdb rotation is performed at 4am UTC time per each -retentionPeriod. \
     If set to 2h, then the indexdb rotation is performed at 4am EET time (the timezone with +2h offset)");
flag!(pub(crate) MIN_SCRAPE_INTERVAL: Duration, "dedup.minScrapeInterval", Duration::ZERO,
    "Leave only the last sample in every time series per each discrete interval \
     equal to -dedup.minScrapeInterval > 0. See also -streamAggr.dedupInterval and https://docs.victoriametrics.com/victoriametrics/single-server-victoriametrics/#deduplication");
flag!(pub(crate) INMEMORY_DATA_FLUSH_INTERVAL: Duration, "inmemoryDataFlushInterval", Duration::from_secs(5),
    "The interval for guaranteed saving of in-memory data to disk. \
     The saved data survives unclean shutdowns such as OOM crash, hardware reset, SIGKILL, etc. \
     Bigger intervals may help increase the lifetime of flash storage with limited write cycles (e.g. Raspberry PI). \
     Smaller intervals increase disk IO load. Minimum supported value is 1s");

flag!(pub(crate) LOG_NEW_SERIES: bool, "logNewSeries", false,
    "Whether to log new series. This option is for debug purposes only. It can lead to performance issues \
     when big number of new series are ingested into VictoriaMetrics");
flag!(pub(crate) DENY_QUERIES_OUTSIDE_RETENTION: bool, "denyQueriesOutsideRetention", false,
    "Whether to deny queries outside the configured -retentionPeriod and -futureRetention. \
     When set, then /api/v1/query_range will return an error for queries with 'from' value outside -retentionPeriod or 'to' value beyond -futureRetention. \
     This may be useful when multiple data sources with distinct retentions are hidden behind query-tee");
flag!(pub(crate) MAX_HOURLY_SERIES: i64, "storage.maxHourlySeries", 0,
    "The maximum number of unique series can be added to the storage during the last hour. \
     Excess series are logged and dropped. This can be useful for limiting series cardinality. See https://docs.victoriametrics.com/victoriametrics/single-server-victoriametrics/#cardinality-limiter . \
     Setting this flag to '-1' sets limit to maximum possible value (2147483647) which is useful in order to enable series tracking without enforcing limits. \
     See also -storage.maxDailySeries");
flag!(pub(crate) MAX_DAILY_SERIES: i64, "storage.maxDailySeries", 0,
    "The maximum number of unique series can be added to the storage during the last 24 hours. \
     Excess series are logged and dropped. This can be useful for limiting series churn rate. See https://docs.victoriametrics.com/victoriametrics/single-server-victoriametrics/#cardinality-limiter . \
     Setting this flag to '-1' sets limit to maximum possible value (2147483647) which is useful in order to enable series tracking without enforcing limits. \
     See also -storage.maxHourlySeries");

flag!(pub(crate) MIN_FREE_DISK_SPACE_BYTES: Bytes, "storage.minFreeDiskSpaceBytes", Bytes::new(100_000_000),
    "The minimum free disk space at -storageDataPath after which the storage stops accepting new data");

flag!(pub(crate) FINAL_DEDUP_SCHEDULE_INTERVAL: Duration, "storage.finalDedupScheduleCheckInterval",
    Duration::from_secs(3600),
    "The interval for checking when final deduplication process should be started.\
     Storage unconditionally adds 25% jitter to the interval value on each check evaluation.\
     \x20Changing the interval to the bigger values may delay downsampling, deduplication for historical data.\
     \x20See also https://docs.victoriametrics.com/victoriametrics/single-server-victoriametrics/#deduplication");

flag!(pub(crate) CACHE_SIZE_STORAGE_TSID: Bytes, "storage.cacheSizeStorageTSID", Bytes::new(0),
    "Overrides max size for storage/tsid cache. \
     See https://docs.victoriametrics.com/victoriametrics/single-server-victoriametrics/#cache-tuning");
flag!(pub(crate) CACHE_SIZE_STORAGE_METRIC_NAME: Bytes, "storage.cacheSizeStorageMetricName", Bytes::new(0),
    "Overrides max size for storage/metricName cache. \
     See https://docs.victoriametrics.com/victoriametrics/single-server-victoriametrics/#cache-tuning");
flag!(pub(crate) CACHE_SIZE_INDEXDB_INDEX_BLOCKS: Bytes, "storage.cacheSizeIndexDBIndexBlocks", Bytes::new(0),
    "Overrides max size for indexdb/indexBlocks cache. \
     See https://docs.victoriametrics.com/victoriametrics/single-server-victoriametrics/#cache-tuning");
flag!(pub(crate) CACHE_SIZE_INDEXDB_DATA_BLOCKS: Bytes, "storage.cacheSizeIndexDBDataBlocks", Bytes::new(0),
    "Overrides max size for indexdb/dataBlocks cache. \
     See https://docs.victoriametrics.com/victoriametrics/single-server-victoriametrics/#cache-tuning");
flag!(pub(crate) CACHE_SIZE_INDEXDB_DATA_BLOCKS_SPARSE: Bytes, "storage.cacheSizeIndexDBDataBlocksSparse",
    Bytes::new(0),
    "Overrides max size for indexdb/dataBlocksSparse cache. \
     See https://docs.victoriametrics.com/victoriametrics/single-server-victoriametrics/#cache-tuning");
flag!(pub(crate) CACHE_SIZE_INDEXDB_TAG_FILTERS: Bytes, "storage.cacheSizeIndexDBTagFilters", Bytes::new(0),
    "Overrides max size for indexdb/tagFiltersToMetricIDs cache. \
     See https://docs.victoriametrics.com/victoriametrics/single-server-victoriametrics/#cache-tuning");

flag!(pub(crate) DISABLE_PER_DAY_INDEX: bool, "disablePerDayIndex", false,
    "Write and use only global index instead of per-day index. \
     This may improve performance and decrease disk space usage for the use cases with fixed set of timeseries scattered across a \
     big time range (for example, when loading years of historical data). \
     See https://docs.victoriametrics.com/victoriametrics/single-server-victoriametrics/#indexdb . \
     The flag must not change during the deployment's lifetime.");
flag!(pub(crate) TRACK_METRIC_NAMES_STATS: bool, "storage.trackMetricNamesStats", true,
    "Whether to track ingest and query requests for timeseries metric names. \
     This feature allows to track metric names unused at query requests. \
     See https://docs.victoriametrics.com/victoriametrics/single-server-victoriametrics/#track-ingested-metrics-usage");
flag!(pub(crate) CACHE_SIZE_METRIC_NAMES_STATS: Bytes, "storage.cacheSizeMetricNamesStats", Bytes::new(0),
    "Overrides max size for storage/metricNamesStatsTracker cache. \
     See https://docs.victoriametrics.com/victoriametrics/single-server-victoriametrics/#cache-tuning");

flag!(pub(crate) IDB_PREFILL_START: Duration, "storage.idbPrefillStart", Duration::from_secs(3600),
    "Specifies how early VictoriaMetrics starts pre-filling indexDB records before indexDB rotation. \
     Starting the pre-fill process earlier can help reduce resource usage spikes during rotation. \
     In most cases, this value should not be changed. The maximum allowed value is 23h.");

flag!(pub(crate) LOG_NEW_SERIES_AUTH_KEY: Password, "logNewSeriesAuthKey", Password::new("logNewSeriesAuthKey"),
    "authKey, which must be passed in query string to /internal/log_new_series. It overrides -httpAuth.*");

flag!(pub(crate) METADATA_STORAGE_SIZE: Bytes, "storage.maxMetadataStorageSize", Bytes::new(0),
    "Overrides max size for metrics metadata entries in-memory storage. \
     If set to 0 or a negative value, defaults to 1% of allowed memory.");

flag!(pub(crate) PRECISION_BITS: i64, "precisionBits", 64,
    "The number of precision bits to store per each value. Lower precision bits improves data compression \
     at the cost of precision loss");
flag!(pub(crate) MAX_UNIQUE_TIMESERIES: i64, "search.maxUniqueTimeseries", 0,
    "The maximum number of unique time series, which can be scanned during every query. \
     This allows protecting against heavy queries, which select unexpectedly high number of series. When set to zero, the limit is automatically calculated based on -search.maxConcurrentRequests (inversely proportional) and memory available to the process (proportional). See also -search.max* command-line flags at vmselect");
flag!(pub(crate) MAX_TAG_KEYS: i64, "search.maxTagKeys", 100_000,
    "The maximum number of tag keys returned per search. \
     See also -search.maxLabelsAPISeries and -search.maxLabelsAPIDuration");
flag!(pub(crate) MAX_TAG_VALUES: i64, "search.maxTagValues", 100_000,
    "The maximum number of tag values returned per search. \
     See also -search.maxLabelsAPISeries and -search.maxLabelsAPIDuration");
flag!(pub(crate) MAX_TAG_VALUE_SUFFIXES_PER_SEARCH: i64, "search.maxTagValueSuffixesPerSearch", 100_000,
    "The maximum number of tag value suffixes returned from /metrics/find");
flag!(pub(crate) SNAPSHOTS_MAX_AGE: RetentionDuration, "snapshotsMaxAge", RetentionDuration::new("3d"),
    "Automatically delete snapshots older than -snapshotsMaxAge if it is set to non-zero duration. Make sure that backup process has enough time to finish the backup before the corresponding snapshot is automatically deleted");

flag!(pub(crate) ACCOUNT_ID: u64, "accountID", 0, "The accountID of the stored data");
flag!(pub(crate) PROJECT_ID: u64, "projectID", 0, "The projectID of the stored data");

/// The value of `-storageDataPath`.
pub fn data_path() -> &'static str {
    STORAGE_DATA_PATH.get()
}

/// The value of `-vmselectAddr`. The server isn't started if it is empty.
pub fn vmselect_addr() -> &'static str {
    VMSELECT_ADDR.get()
}

/// The value of `-rpc.disableCompression`.
pub fn rpc_disable_compression() -> bool {
    *RPC_DISABLE_COMPRESSION.get()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signed_duration() {
        let f = |s: &str, secs: i64, shown: &str| {
            let d = SignedDuration::parse(s).unwrap();
            assert_eq!((d.as_secs_i64(), d.to_flag_string().as_str()), (secs, shown), "{s}");
        };
        f("0", 0, "0s");
        f("-0", 0, "0s");
        f("2h", 7200, "2h0m0s");
        f("-5h", -18000, "-5h0m0s");
        for s in ["", "-", "--1h", "-+1h", "1"] {
            assert!(SignedDuration::parse(s).is_err(), "{s}");
        }
    }
}
