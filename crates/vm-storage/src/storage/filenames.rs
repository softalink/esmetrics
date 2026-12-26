//! Names of files and directories in the storage.

pub const METAINDEX_FILENAME: &str = "metaindex.bin";
pub const INDEX_FILENAME: &str = "index.bin";
pub const VALUES_FILENAME: &str = "values.bin";
pub const TIMESTAMPS_FILENAME: &str = "timestamps.bin";
pub const PARTS_FILENAME: &str = "parts.json";
pub const METADATA_FILENAME: &str = "metadata.json";

pub const APPLIED_RETENTION_FILENAME: &str = "appliedRetention.txt";
pub const RESET_CACHE_ON_STARTUP_FILENAME: &str = "reset_cache_on_startup";

pub const TSID_CACHE_FILENAME: &str = "metricName_tsid";
pub const METRIC_ID_CACHE_FILENAME: &str = "metricID_tsid";
pub const METRIC_NAME_CACHE_FILENAME: &str = "metricID_metricName";
pub const PREV_HOUR_METRIC_IDS_FILENAME: &str = "prev_hour_metric_ids_v2";
pub const CURR_HOUR_METRIC_IDS_FILENAME: &str = "curr_hour_metric_ids_v2";
pub const NEXT_DAY_METRIC_IDS_FILENAME: &str = "next_day_metric_ids_v3";
pub const METRIC_NAME_TRACKER_FILENAME: &str = "metric_usage_tracker";

pub const SMALL_DIRNAME: &str = "small";
pub const BIG_DIRNAME: &str = "big";

pub const INDEXDB_DIRNAME: &str = "indexdb";
pub const DATA_DIRNAME: &str = "data";
pub const METADATA_DIRNAME: &str = "metadata";
pub const SNAPSHOTS_DIRNAME: &str = "snapshots";
pub const CACHE_DIRNAME: &str = "cache";
