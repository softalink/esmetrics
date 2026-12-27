//! The flags for reading OpenTSDB, InfluxDB and remote read.
use crate::cli::{Flag, Kind};

pub const OTSDB_ADDR: &str = "otsdb-addr";
pub const OTSDB_CONCURRENCY: &str = "otsdb-concurrency";
pub const OTSDB_RETENTIONS: &str = "otsdb-retentions";
pub const OTSDB_FILTERS: &str = "otsdb-filters";
pub const OTSDB_OFFSET_DAYS: &str = "otsdb-offset-days";
pub const OTSDB_HARD_TS_START: &str = "otsdb-hard-ts-start";
pub const OTSDB_QUERY_LIMIT: &str = "otsdb-query-limit";
pub const OTSDB_MSECS_TIME: &str = "otsdb-msecstime";
pub const OTSDB_NORMALIZE: &str = "otsdb-normalize";
pub const OTSDB_CERT_FILE: &str = "otsdb-cert-file";
pub const OTSDB_KEY_FILE: &str = "otsdb-key-file";
pub const OTSDB_CA_FILE: &str = "otsdb-CA-file";
pub const OTSDB_SERVER_NAME: &str = "otsdb-server-name";
pub const OTSDB_INSECURE_SKIP_VERIFY: &str = "otsdb-insecure-skip-verify";
pub const INFLUX_ADDR: &str = "influx-addr";
pub const INFLUX_USER: &str = "influx-user";
pub const INFLUX_PASSWORD: &str = "influx-password";
pub const INFLUX_DB: &str = "influx-database";
pub const INFLUX_RETENTION: &str = "influx-retention-policy";
pub const INFLUX_CHUNK_SIZE: &str = "influx-chunk-size";
pub const INFLUX_CONCURRENCY: &str = "influx-concurrency";
pub const INFLUX_FILTER_SERIES: &str = "influx-filter-series";
pub const INFLUX_FILTER_TIME_START: &str = "influx-filter-time-start";
pub const INFLUX_FILTER_TIME_END: &str = "influx-filter-time-end";
pub const INFLUX_MEASUREMENT_FIELD_SEPARATOR: &str = "influx-measurement-field-separator";
pub const INFLUX_SKIP_DATABASE_LABEL: &str = "influx-skip-database-label";
pub const INFLUX_PROMETHEUS_MODE: &str = "influx-prometheus-mode";
pub const INFLUX_CERT_FILE: &str = "influx-cert-file";
pub const INFLUX_KEY_FILE: &str = "influx-key-file";
pub const INFLUX_CA_FILE: &str = "influx-CA-file";
pub const INFLUX_SERVER_NAME: &str = "influx-server-name";
pub const INFLUX_INSECURE_SKIP_VERIFY: &str = "influx-insecure-skip-verify";
pub const REMOTE_READ_CONCURRENCY: &str = "remote-read-concurrency";
pub const REMOTE_READ_FILTER_TIME_START: &str = "remote-read-filter-time-start";
pub const REMOTE_READ_FILTER_TIME_END: &str = "remote-read-filter-time-end";
pub const REMOTE_READ_FILTER_LABEL: &str = "remote-read-filter-label";
pub const REMOTE_READ_FILTER_LABEL_VALUE: &str = "remote-read-filter-label-value";
pub const REMOTE_READ: &str = "remote-read";
pub const REMOTE_READ_USE_STREAM: &str = "remote-read-use-stream";
pub const REMOTE_READ_STEP_INTERVAL: &str = "remote-read-step-interval";
pub const REMOTE_READ_FILTER_TIME_REVERSE: &str = "remote-read-filter-time-reverse";
pub const REMOTE_READ_SRC_ADDR: &str = "remote-read-src-addr";
pub const REMOTE_READ_USER: &str = "remote-read-user";
pub const REMOTE_READ_PASSWORD: &str = "remote-read-password";
pub const REMOTE_READ_HTTP_TIMEOUT: &str = "remote-read-http-timeout";
pub const REMOTE_READ_HEADERS: &str = "remote-read-headers";
pub const REMOTE_READ_CERT_FILE: &str = "remote-read-cert-file";
pub const REMOTE_READ_KEY_FILE: &str = "remote-read-key-file";
pub const REMOTE_READ_CA_FILE: &str = "remote-read-CA-file";
pub const REMOTE_READ_SERVER_NAME: &str = "remote-read-server-name";
pub const REMOTE_READ_INSECURE_SKIP_VERIFY: &str = "remote-read-insecure-skip-verify";
pub const REMOTE_READ_DISABLE_PATH_APPEND: &str = "remote-read-disable-path-append";

pub fn otsdb_flags() -> Vec<Flag> {
    vec![
        Flag::new(OTSDB_ADDR, Kind::String("http://localhost:4242".into()), "OpenTSDB server addr").required(),
        Flag::new(OTSDB_CONCURRENCY, Kind::Int(1), "Number of concurrently running fetch queries to OpenTSDB per metric"),
        Flag::new(OTSDB_RETENTIONS, Kind::Strings(&[]), "Retentions patterns to collect on. Each pattern should describe the aggregation performed for the query, the row size (in HBase) that will define how long each individual query is, and the time range to query for. e.g. sum-1m-avg:1h:3d. The first time range defined should be a multiple of the row size in HBase. e.g. if the row size is 2 hours, 4h is good, 5h less so. We want each query to land on unique rows.").required(),
        Flag::new(OTSDB_FILTERS, Kind::Strings(&["a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k", "l", "m", "n", "o", "p", "q", "r", "s", "t", "u", "v", "w", "x", "y", "z"]), "Filters to process for discovering metrics in OpenTSDB"),
        Flag::new(OTSDB_OFFSET_DAYS, Kind::Int(0), "Days to offset our 'starting' point for collecting data from OpenTSDB"),
        Flag::new(OTSDB_HARD_TS_START, Kind::Int(0), "A specific timestamp to start from, will override using an offset"),
        Flag::new(OTSDB_QUERY_LIMIT, Kind::Int(100000000), "Result limit on meta queries to OpenTSDB (affects both metric name and tag value queries, recommended to use a value exceeding your largest series)"),
        Flag::new(OTSDB_MSECS_TIME, Kind::Bool(false), "Whether OpenTSDB is writing values in milliseconds or seconds"),
        Flag::new(OTSDB_NORMALIZE, Kind::Bool(false), "Whether to normalize all data received to lower case before forwarding to VictoriaMetrics"),
        Flag::string(OTSDB_CERT_FILE, "Optional path to client-side TLS certificate file to use when connecting to -otsdb-addr"),
        Flag::string(OTSDB_KEY_FILE, "Optional path to client-side TLS key to use when connecting to -otsdb-addr"),
        Flag::string(OTSDB_CA_FILE, "Optional path to TLS CA file to use for verifying connections to -otsdb-addr. By default, system CA is used"),
        Flag::string(OTSDB_SERVER_NAME, "Optional TLS server name to use for connections to -otsdb-addr. By default, the server name from -otsdb-addr is used"),
        Flag::new(OTSDB_INSECURE_SKIP_VERIFY, Kind::Bool(false), "Whether to skip tls verification when connecting to -otsdb-addr"),
    ]
}

pub fn influx_flags() -> Vec<Flag> {
    vec![
        Flag::new(INFLUX_ADDR, Kind::String("http://localhost:8086".into()), "InfluxDB server addr"),
        Flag::string(INFLUX_USER, "InfluxDB user").env("INFLUX_USERNAME"),
        Flag::string(INFLUX_PASSWORD, "InfluxDB user password").env("INFLUX_PASSWORD"),
        Flag::string(INFLUX_DB, "InfluxDB database").required(),
        Flag::new(INFLUX_RETENTION, Kind::String("autogen".into()), "InfluxDB retention policy"),
        Flag::new(
            INFLUX_CHUNK_SIZE,
            Kind::Int(10000),
            "The chunkSize defines max amount of series to be returned in one chunk",
        ),
        Flag::new(INFLUX_CONCURRENCY, Kind::Int(1), "Number of concurrently running fetch queries to InfluxDB"),
        Flag::string(
            INFLUX_FILTER_SERIES,
            "InfluxDB filter expression to select series. E.g. \"from cpu where arch='x86' AND hostname='host_2753'\".\nSee for details https://docs.influxdata.com/influxdb/v1.7/query_language/schema_exploration#show-series",
        ),
        Flag::string(
            INFLUX_FILTER_TIME_START,
            "The time filter to select timeseries with timestamp equal or higher than provided value. E.g. '2020-01-01T20:07:00Z'",
        ),
        Flag::string(
            INFLUX_FILTER_TIME_END,
            "The time filter to select timeseries with timestamp equal or lower than provided value. E.g. '2020-01-01T20:07:00Z'",
        ),
        Flag::new(
            INFLUX_MEASUREMENT_FIELD_SEPARATOR,
            Kind::String("_".into()),
            "The {separator} symbol used to concatenate {measurement} and {field} names into series name {measurement}{separator}{field}.",
        ),
        Flag::new(
            INFLUX_SKIP_DATABASE_LABEL,
            Kind::Bool(false),
            "Whether to skip adding the label 'db' to timeseries.",
        ),
        Flag::new(
            INFLUX_PROMETHEUS_MODE,
            Kind::Bool(false),
            "Whether to restore the original timeseries name previously written from Prometheus to InfluxDB v1 via remote_write.",
        ),
        Flag::string(
            INFLUX_CERT_FILE,
            "Optional path to client-side TLS certificate file to use when connecting to -influx-addr",
        ),
        Flag::string(INFLUX_KEY_FILE, "Optional path to client-side TLS key to use when connecting to -influx-addr"),
        Flag::string(
            INFLUX_CA_FILE,
            "Optional path to TLS CA file to use for verifying connections to -influx-addr. By default, system CA is used",
        ),
        Flag::string(
            INFLUX_SERVER_NAME,
            "Optional TLS server name to use for connections to -influx-addr. By default, the server name from -influx-addr is used",
        ),
        Flag::new(
            INFLUX_INSECURE_SKIP_VERIFY,
            Kind::Bool(false),
            "Whether to skip tls verification when connecting to -influx-addr",
        ),
    ]
}

pub fn remote_read_flags() -> Vec<Flag> {
    vec![
        Flag::new(REMOTE_READ_CONCURRENCY, Kind::Int(1), "Number of concurrently running remote read readers"),
        Flag::new(REMOTE_READ_FILTER_TIME_START, Kind::Timestamp, "The time filter in RFC3339 format to select timeseries with timestamp equal or higher than provided value. E.g. '2020-01-01T20:07:00Z'").required(),
        Flag::new(REMOTE_READ_FILTER_TIME_END, Kind::Timestamp, "The time filter in RFC3339 format to select timeseries with timestamp equal or lower than provided value. E.g. '2020-01-01T20:07:00Z'"),
        Flag::new(REMOTE_READ_FILTER_LABEL, Kind::Strings(&[]), "Prometheus label name to filter timeseries by. E.g. '__name__' will filter timeseries by name.").default_text("__name__"),
        Flag::new(REMOTE_READ_FILTER_LABEL_VALUE, Kind::Strings(&[]), "Prometheus regular expression to filter label from \"remote-read-filter-label-value\" flag.").default_text(".*"),
        Flag::new(REMOTE_READ, Kind::Bool(false), "Use Prometheus remote read protocol"),
        Flag::new(REMOTE_READ_USE_STREAM, Kind::Bool(false), "Defines whether to use SAMPLES or STREAMED_XOR_CHUNKS mode. By default, is uses SAMPLES mode. See https://prometheus.io/docs/prometheus/latest/querying/remote_read_api/#streamed-chunks"),
        Flag::string(REMOTE_READ_STEP_INTERVAL, "The time interval to split the migration into steps. For example, to migrate 1y of data with '--remote-read-step-interval=month' vmctl will execute it in 12 separate requests from the beginning of the time range to its end. To reverse the order use '--remote-read-filter-time-reverse'. Requires setting '--remote-read-filter-time-start'. Valid values are 'month','week','day','hour','minute'.").required(),
        Flag::new(REMOTE_READ_FILTER_TIME_REVERSE, Kind::Bool(false), "Whether to reverse the order of time intervals split by '--remote-read-step-interval' cmd-line flag. When set, the migration will start from the newest to the oldest data."),
        Flag::string(REMOTE_READ_SRC_ADDR, "Remote read address to perform read from.").required(),
        Flag::string(REMOTE_READ_USER, "Remote read username for basic auth").env("REMOTE_READ_USERNAME"),
        Flag::string(REMOTE_READ_PASSWORD, "Remote read password for basic auth").env("REMOTE_READ_PASSWORD"),
        Flag::new(REMOTE_READ_HTTP_TIMEOUT, Kind::Duration(0), "Timeout defines timeout for HTTP requests made by remote read client"),
        Flag::string(REMOTE_READ_HEADERS, "Optional HTTP headers to send with each request to the corresponding remote source storage \nFor example, --remote-read-headers='My-Auth:foobar' would send 'My-Auth: foobar' HTTP header with every request to the corresponding remote source storage. \nMultiple headers must be delimited by '^^': --remote-read-headers='header1:value1^^header2:value2'"),
        Flag::string(REMOTE_READ_CERT_FILE, "Optional path to client-side TLS certificate file to use when connecting to -remote-read-src-addr"),
        Flag::string(REMOTE_READ_KEY_FILE, "Optional path to client-side TLS key to use when connecting to -remote-read-src-addr"),
        Flag::string(REMOTE_READ_CA_FILE, "Optional path to TLS CA file to use for verifying connections to -remote-read-src-addr. By default, system CA is used"),
        Flag::string(REMOTE_READ_SERVER_NAME, "Optional TLS server name to use for connections to remoteReadSrcAddr. By default, the server name from -remote-read-src-addr is used"),
        Flag::new(REMOTE_READ_INSECURE_SKIP_VERIFY, Kind::Bool(false), "Whether to skip TLS certificate verification when connecting to the remote read address"),
        Flag::new(REMOTE_READ_DISABLE_PATH_APPEND, Kind::Bool(false), "Whether to disable automatic appending of the /api/v1/read suffix to --remote-read-src-addr"),
    ]
}
