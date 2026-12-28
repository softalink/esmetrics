//! The flags of all the modes and those of the importer.
use crate::cli::{Flag, Kind};

/// In nanoseconds.
const SECOND: i64 = 1_000_000_000;

pub const GLOBAL_SILENT: &str = "s";
pub const GLOBAL_VERBOSE: &str = "verbose";
pub const GLOBAL_DISABLE_PROGRESS_BAR: &str = "disable-progress-bar";
pub const GLOBAL_PUSH_METRICS_URL: &str = "pushmetrics.url";
pub const GLOBAL_PUSH_METRICS_INTERVAL: &str = "pushmetrics.interval";
pub const GLOBAL_PUSH_EXTRA_LABELS: &str = "pushmetrics.extraLabel";
pub const GLOBAL_PUSH_HEADERS: &str = "pushmetrics.header";
pub const GLOBAL_PUSH_DISABLE_COMPRESSION: &str = "pushmetrics.disableCompression";
pub const STATE_DIR: &str = "state-dir";
pub const VM_ADDR: &str = "vm-addr";
pub const VM_USER: &str = "vm-user";
pub const VM_PASSWORD: &str = "vm-password";
pub const VM_HEADERS: &str = "vm-headers";
pub const VM_BEARER_TOKEN: &str = "vm-bearer-token";
pub const VM_ACCOUNT_ID: &str = "vm-account-id";
pub const VM_CONCURRENCY: &str = "vm-concurrency";
pub const VM_COMPRESS: &str = "vm-compress";
pub const VM_BATCH_SIZE: &str = "vm-batch-size";
pub const VM_SIGNIFICANT_FIGURES: &str = "vm-significant-figures";
pub const VM_ROUND_DIGITS: &str = "vm-round-digits";
pub const VM_EXTRA_LABEL: &str = "vm-extra-label";
pub const VM_RATE_LIMIT: &str = "vm-rate-limit";
pub const VM_CERT_FILE: &str = "vm-cert-file";
pub const VM_KEY_FILE: &str = "vm-key-file";
pub const VM_CA_FILE: &str = "vm-CA-file";
pub const VM_SERVER_NAME: &str = "vm-server-name";
pub const VM_INSECURE_SKIP_VERIFY: &str = "vm-insecure-skip-verify";
pub const VM_BACKOFF_RETRIES: &str = "vm-backoff-retries";
pub const VM_BACKOFF_FACTOR: &str = "vm-backoff-factor";
pub const VM_BACKOFF_MIN_DURATION: &str = "vm-backoff-min-duration";

pub fn global_flags() -> Vec<Flag> {
    vec![
        Flag::new(
            GLOBAL_SILENT,
            Kind::Bool(false),
            "Whether to run in silent mode. If set to true no confirmation prompts will appear.",
        ),
        Flag::new(GLOBAL_VERBOSE, Kind::Bool(false), "Whether to enable verbosity in logs output."),
        Flag::new(GLOBAL_DISABLE_PROGRESS_BAR, Kind::Bool(false), "Whether to disable progress bar during the import."),
        Flag::new(
            GLOBAL_PUSH_METRICS_URL,
            Kind::Strings(&[]),
            "Optional URL to push metrics. See https://docs.victoriametrics.com/victoriametrics/single-server-victoriametrics/#push-metrics",
        ),
        Flag::new(
            GLOBAL_PUSH_METRICS_INTERVAL,
            Kind::Duration(10 * SECOND),
            "Interval for pushing metrics to every -pushmetrics.url",
        ),
        Flag::new(
            GLOBAL_PUSH_EXTRA_LABELS,
            Kind::Strings(&[]),
            "Extra labels to add to pushed metrics. In case of collision, label value defined by flag will have priority. Flag can be set multiple times, to add few additional labels. For example, -pushmetrics.extraLabel='instance=\"foo\"' adds instance=\"foo\" label to all the metrics pushed to every -pushmetrics.url",
        ),
        Flag::new(
            GLOBAL_PUSH_HEADERS,
            Kind::Strings(&[]),
            "Optional HTTP headers to add to pushed metrics. Flag can be set multiple times, to add few additional headers.",
        ),
        Flag::new(
            GLOBAL_PUSH_DISABLE_COMPRESSION,
            Kind::Bool(false),
            "Whether to disable compression when pushing metrics.",
        ),
    ]
}

pub fn state_flags() -> Vec<Flag> {
    vec![Flag::string(
        STATE_DIR,
        "Directory for migration state files, which allow resuming interrupted migrations when per-metric migration is enabled. The current working directory is used if empty. Supported only in vm-native mode - see https://docs.victoriametrics.com/victoriametrics/vmctl/victoriametrics/#resuming-migration",
    )]
}

pub fn vm_flags() -> Vec<Flag> {
    vec![
        Flag::new(
            VM_ADDR,
            Kind::String("http://localhost:8428".into()),
            "VictoriaMetrics address to perform import requests. \nShould be the same as --httpListenAddr value for single-node version or vminsert component. \nWhen importing into the clustered version do not forget to set additionally --vm-account-id flag. \nPlease note, that vmctl performs initial readiness check for the given address by checking /health endpoint.",
        ),
        Flag::string(VM_USER, "VictoriaMetrics username for basic auth").env("VM_USERNAME"),
        Flag::string(VM_PASSWORD, "VictoriaMetrics password for basic auth").env("VM_PASSWORD"),
        Flag::string(
            VM_HEADERS,
            "Optional HTTP headers to send with each request to the corresponding destination address. \nFor example, --vm-headers='My-Auth:foobar' would send 'My-Auth: foobar' HTTP header with every request to the corresponding destination address. \nMultiple headers must be delimited by '^^': --vm-headers='header1:value1^^header2:value2'",
        ),
        Flag::string(VM_BEARER_TOKEN, "Optional bearer auth token to use for the corresponding --vm-addr"),
        Flag::string(
            VM_ACCOUNT_ID,
            "AccountID is an arbitrary 32-bit integer identifying namespace for data ingestion (aka tenant). \nAccountID is required when importing into the clustered version of VictoriaMetrics. \nIt is possible to set it as accountID:projectID, where projectID is also arbitrary 32-bit integer. \nIf projectID isn't set, then it equals to 0",
        ),
        Flag::new(VM_CONCURRENCY, Kind::Uint(2), "Number of workers concurrently performing import requests to VM"),
        Flag::new(VM_COMPRESS, Kind::Bool(true), "Whether to apply gzip compression to import requests"),
        Flag::new(
            VM_BATCH_SIZE,
            Kind::Int(200000),
            "How many samples importer collects before sending the import request to VM",
        ),
        Flag::new(
            VM_SIGNIFICANT_FIGURES,
            Kind::Int(0),
            "The number of significant figures to leave in metric values before importing. See https://en.wikipedia.org/wiki/Significant_figures. Zero value saves all the significant figures. This option may be used for increasing on-disk compression level for the stored metrics. See also --vm-round-digits option",
        ),
        Flag::new(
            VM_ROUND_DIGITS,
            Kind::Int(100),
            "Round metric values to the given number of decimal digits after the point. This option may be used for increasing on-disk compression level for the stored metrics. See also --vm-significant-figures option",
        ),
        Flag::new(
            VM_EXTRA_LABEL,
            Kind::Strings(&[]),
            "Extra labels, that will be added to imported timeseries. In case of collision, label value defined by flag will have priority. Flag can be set multiple times, to add few additional labels.",
        ),
        Flag::new(
            VM_RATE_LIMIT,
            Kind::Int(0),
            "Optional data transfer rate limit in bytes per second.\nBy default, the rate limit is disabled. It can be useful for limiting load on configured via '--vm-addr' destination.",
        ),
        Flag::string(
            VM_CERT_FILE,
            "Optional path to client-side TLS certificate file to use when connecting to '--vm-addr'",
        ),
        Flag::string(VM_KEY_FILE, "Optional path to client-side TLS key to use when connecting to '--vm-addr'"),
        Flag::string(
            VM_CA_FILE,
            "Optional path to TLS CA file to use for verifying connections to '--vm-addr'. By default, system CA is used",
        ),
        Flag::string(
            VM_SERVER_NAME,
            "Optional TLS server name to use for connections to '--vm-addr'. By default, the server name from '--vm-addr' is used",
        ),
        Flag::new(
            VM_INSECURE_SKIP_VERIFY,
            Kind::Bool(false),
            "Whether to skip tls verification when connecting to '--vm-addr'",
        ),
        Flag::new(VM_BACKOFF_RETRIES, Kind::Int(10), "How many import retries to perform before giving up."),
        Flag::new(
            VM_BACKOFF_FACTOR,
            Kind::Float(1.8),
            "Factor to multiply the base duration after each failed import retry. Must be greater than 1.0",
        ),
        Flag::new(
            VM_BACKOFF_MIN_DURATION,
            Kind::Duration(2 * SECOND),
            "Minimum duration to wait before the first import retry. Each subsequent import retry will be multiplied by the '--vm-backoff-factor'.",
        ),
    ]
}
