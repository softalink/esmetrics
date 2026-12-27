//! The flags of the native mode.
use super::common::{VM_CONCURRENCY, VM_EXTRA_LABEL, VM_RATE_LIMIT};
use crate::cli::{Flag, Kind};

/// In nanoseconds.
const SECOND: i64 = 1_000_000_000;

pub const VM_NATIVE_FILTER_MATCH: &str = "vm-native-filter-match";
pub const VM_NATIVE_FILTER_TIME_START: &str = "vm-native-filter-time-start";
pub const VM_NATIVE_FILTER_TIME_END: &str = "vm-native-filter-time-end";
pub const VM_NATIVE_STEP_INTERVAL: &str = "vm-native-step-interval";
pub const VM_NATIVE_FILTER_TIME_REVERSE: &str = "vm-native-filter-time-reverse";
pub const VM_NATIVE_DISABLE_HTTP_KEEP_ALIVE: &str = "vm-native-disable-http-keep-alive";
pub const VM_NATIVE_SRC_ADDR: &str = "vm-native-src-addr";
pub const VM_NATIVE_SRC_USER: &str = "vm-native-src-user";
pub const VM_NATIVE_SRC_PASSWORD: &str = "vm-native-src-password";
pub const VM_NATIVE_SRC_HEADERS: &str = "vm-native-src-headers";
pub const VM_NATIVE_SRC_BEARER_TOKEN: &str = "vm-native-src-bearer-token";
pub const VM_NATIVE_SRC_CERT_FILE: &str = "vm-native-src-cert-file";
pub const VM_NATIVE_SRC_KEY_FILE: &str = "vm-native-src-key-file";
pub const VM_NATIVE_SRC_CA_FILE: &str = "vm-native-src-ca-file";
pub const VM_NATIVE_SRC_SERVER_NAME: &str = "vm-native-src-server-name";
pub const VM_NATIVE_SRC_INSECURE_SKIP_VERIFY: &str = "vm-native-src-insecure-skip-verify";
pub const VM_NATIVE_DST_ADDR: &str = "vm-native-dst-addr";
pub const VM_NATIVE_DST_USER: &str = "vm-native-dst-user";
pub const VM_NATIVE_DST_PASSWORD: &str = "vm-native-dst-password";
pub const VM_NATIVE_DST_HEADERS: &str = "vm-native-dst-headers";
pub const VM_NATIVE_DST_BEARER_TOKEN: &str = "vm-native-dst-bearer-token";
pub const VM_NATIVE_DST_CERT_FILE: &str = "vm-native-dst-cert-file";
pub const VM_NATIVE_DST_KEY_FILE: &str = "vm-native-dst-key-file";
pub const VM_NATIVE_DST_CA_FILE: &str = "vm-native-dst-ca-file";
pub const VM_NATIVE_DST_SERVER_NAME: &str = "vm-native-dst-server-name";
pub const VM_NATIVE_DST_INSECURE_SKIP_VERIFY: &str = "vm-native-dst-insecure-skip-verify";
pub const VM_INTER_CLUSTER: &str = "vm-intercluster";
pub const VM_NATIVE_DISABLE_PER_METRIC_MIGRATION: &str = "vm-native-disable-per-metric-migration";
pub const VM_NATIVE_DISABLE_BINARY_PROTOCOL: &str = "vm-native-disable-binary-protocol";
pub const VM_NATIVE_BACKOFF_RETRIES: &str = "vm-native-backoff-retries";
pub const VM_NATIVE_BACKOFF_FACTOR: &str = "vm-native-backoff-factor";
pub const VM_NATIVE_BACKOFF_MIN_DURATION: &str = "vm-native-backoff-min-duration";

pub fn vm_native_flags() -> Vec<Flag> {
    vec![
        Flag::new(VM_NATIVE_FILTER_MATCH, Kind::String("{__name__!=\"\"}".into()), "Time series selector to match series for export. For example, select {instance!=\"localhost\"} will match all series with \"instance\" label different to \"localhost\".\n See more details here https://docs.victoriametrics.com/victoriametrics/single-server-victoriametrics/#how-to-export-data-in-native-format"),
        Flag::string(VM_NATIVE_FILTER_TIME_START, "The time filter may contain different timestamp formats. See more details here https://docs.victoriametrics.com/victoriametrics/single-server-victoriametrics/#timestamp-formats").required(),
        Flag::string(VM_NATIVE_FILTER_TIME_END, "The time filter may contain different timestamp formats. See more details here https://docs.victoriametrics.com/victoriametrics/single-server-victoriametrics/#timestamp-formats").required(),
        Flag::new(VM_NATIVE_STEP_INTERVAL, Kind::String("month".into()), "The time interval to split the migration into steps. For example, to migrate 1y of data with '--vm-native-step-interval=month' vmctl will execute it in 12 separate requests from the beginning of the time range to its end. To reverse the order use '--vm-native-filter-time-reverse'. Requires setting '--vm-native-filter-time-start'. Valid values are 'month','week','day','hour','minute'."),
        Flag::new(VM_NATIVE_FILTER_TIME_REVERSE, Kind::Bool(false), "Whether to reverse the order of time intervals split by '--vm-native-step-interval' cmd-line flag. When set, the migration will start from the newest to the oldest data."),
        Flag::new(VM_NATIVE_DISABLE_HTTP_KEEP_ALIVE, Kind::Bool(false), "Disable HTTP persistent connections for requests made to VictoriaMetrics components during export"),
        Flag::string(VM_NATIVE_SRC_ADDR, "VictoriaMetrics address to perform export from. \n Should be the same as --httpListenAddr value for single-node version or vmselect component. If exporting from cluster version see https://docs.victoriametrics.com/victoriametrics/cluster-victoriametrics/#url-format").required(),
        Flag::string(VM_NATIVE_SRC_USER, "VictoriaMetrics username for basic auth").env("VM_NATIVE_SRC_USERNAME"),
        Flag::string(VM_NATIVE_SRC_PASSWORD, "VictoriaMetrics password for basic auth").env("VM_NATIVE_SRC_PASSWORD"),
        Flag::string(VM_NATIVE_SRC_HEADERS, "Optional HTTP headers to send with each request to the corresponding source address. \nFor example, --vm-native-src-headers='My-Auth:foobar' would send 'My-Auth: foobar' HTTP header with every request to the corresponding source address. \nMultiple headers must be delimited by '^^': --vm-native-src-headers='header1:value1^^header2:value2'"),
        Flag::string(VM_NATIVE_SRC_BEARER_TOKEN, "Optional bearer auth token to use for the corresponding --vm-native-src-addr"),
        Flag::string(VM_NATIVE_SRC_CERT_FILE, "Optional path to client-side TLS certificate file to use when connecting to --vm-native-src-addr"),
        Flag::string(VM_NATIVE_SRC_KEY_FILE, "Optional path to client-side TLS key to use when connecting to --vm-native-src-addr"),
        Flag::string(VM_NATIVE_SRC_CA_FILE, "Optional path to TLS CA file to use for verifying connections to --vm-native-src-addr. By default, system CA is used"),
        Flag::string(VM_NATIVE_SRC_SERVER_NAME, "Optional TLS server name to use for connections to --vm-native-src-addr. By default, the server name from --vm-native-src-addr is used"),
        Flag::new(VM_NATIVE_SRC_INSECURE_SKIP_VERIFY, Kind::Bool(false), "Whether to skip TLS certificate verification when connecting to --vm-native-src-addr"),
        Flag::string(VM_NATIVE_DST_ADDR, "VictoriaMetrics address to perform import to. \n Should be the same as --httpListenAddr value for single-node version or vminsert component. If importing into cluster version see https://docs.victoriametrics.com/victoriametrics/cluster-victoriametrics/#url-format").required(),
        Flag::string(VM_NATIVE_DST_USER, "VictoriaMetrics username for basic auth").env("VM_NATIVE_DST_USERNAME"),
        Flag::string(VM_NATIVE_DST_PASSWORD, "VictoriaMetrics password for basic auth").env("VM_NATIVE_DST_PASSWORD"),
        Flag::string(VM_NATIVE_DST_HEADERS, "Optional HTTP headers to send with each request to the corresponding destination address. \nFor example, --vm-native-dst-headers='My-Auth:foobar' would send 'My-Auth: foobar' HTTP header with every request to the corresponding destination address. \nMultiple headers must be delimited by '^^': --vm-native-dst-headers='header1:value1^^header2:value2'"),
        Flag::string(VM_NATIVE_DST_BEARER_TOKEN, "Optional bearer auth token to use for the corresponding --vm-native-dst-addr"),
        Flag::string(VM_NATIVE_DST_CERT_FILE, "Optional path to client-side TLS certificate file to use when connecting to --vm-native-dst-addr"),
        Flag::string(VM_NATIVE_DST_KEY_FILE, "Optional path to client-side TLS key to use when connecting to --vm-native-dst-addr"),
        Flag::string(VM_NATIVE_DST_CA_FILE, "Optional path to TLS CA file to use for verifying connections to --vm-native-dst-addr. By default, system CA is used"),
        Flag::string(VM_NATIVE_DST_SERVER_NAME, "Optional TLS server name to use for connections to --vm-native-dst-addr. By default, the server name from --vm-native-dst-addr is used"),
        Flag::new(VM_NATIVE_DST_INSECURE_SKIP_VERIFY, Kind::Bool(false), "Whether to skip TLS certificate verification when connecting to --vm-native-dst-addr"),
        Flag::new(VM_EXTRA_LABEL, Kind::Strings(&[]), "Extra labels, that will be added to imported timeseries. In case of collision, label value defined by flag will have priority. Flag can be set multiple times, to add few additional labels."),
        Flag::new(VM_RATE_LIMIT, Kind::Int(0), "Optional data transfer rate limit in bytes per second.\nBy default, the rate limit is disabled. It can be useful for limiting load on source or destination databases. \nRate limit is applied per worker, see --vm-concurrency."),
        Flag::new(VM_INTER_CLUSTER, Kind::Bool(false), "Enables cluster-to-cluster migration mode with automatic tenants data migration.\n In this mode --vm-native-src-addr flag format is: 'http://vmselect:8481/'. --vm-native-dst-addr flag format is: http://vminsert:8480/. \n TenantID will be appended automatically after discovering tenants from src."),
        Flag::new(VM_CONCURRENCY, Kind::Uint(2), "Number of workers concurrently performing import requests to VM"),
        Flag::new(VM_NATIVE_DISABLE_PER_METRIC_MIGRATION, Kind::Bool(false), "Defines whether to disable per-metric migration and migrate all data via one connection. In this mode, vmctl makes less export/import requests, but can't provide a progress bar, retry failed requests, or resume the migration state (https://docs.victoriametrics.com/victoriametrics/vmctl/victoriametrics/#resuming-migration)."),
        Flag::new(VM_NATIVE_DISABLE_BINARY_PROTOCOL, Kind::Bool(false), "Whether to use https://docs.victoriametrics.com/victoriametrics/single-server-victoriametrics/#how-to-export-data-in-json-line-format instead of https://docs.victoriametrics.com/victoriametrics/single-server-victoriametrics/#how-to-export-data-in-native-format API. Binary export/import API protocol implies less network and resource usage, as it transfers compressed binary data blocks. Non-binary export/import API is less efficient, but supports deduplication if it is configured on vm-native-src-addr side."),
        Flag::new(VM_NATIVE_BACKOFF_RETRIES, Kind::Int(10), "How many export/import retries to perform before giving up."),
        Flag::new(VM_NATIVE_BACKOFF_FACTOR, Kind::Float(1.8), "Factor to multiply the base duration after each failed export/import retry. Must be greater than 1.0"),
        Flag::new(VM_NATIVE_BACKOFF_MIN_DURATION, Kind::Duration(2 * SECOND), "Minimum duration to wait before the first export/import retry. Each subsequent export/import retry will be multiplied by the '--vm-native-backoff-factor'."),
    ]
}
