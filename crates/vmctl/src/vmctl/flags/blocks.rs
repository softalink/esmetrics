//! The flags for reading Prometheus, Thanos and Mimir blocks.
use crate::cli::{Flag, Kind};

pub const PROM_SNAPSHOT: &str = "prom-snapshot";
pub const PROM_CONCURRENCY: &str = "prom-concurrency";
pub const PROM_FILTER_TIME_START: &str = "prom-filter-time-start";
pub const PROM_FILTER_TIME_END: &str = "prom-filter-time-end";
pub const PROM_FILTER_LABEL: &str = "prom-filter-label";
pub const PROM_FILTER_LABEL_VALUE: &str = "prom-filter-label-value";
pub const PROM_TEMPORARY_DIR_PATH: &str = "prom-tmp-dir-path";
pub const THANOS_SNAPSHOT: &str = "thanos-snapshot";
pub const THANOS_CONCURRENCY: &str = "thanos-concurrency";
pub const THANOS_FILTER_TIME_START: &str = "thanos-filter-time-start";
pub const THANOS_FILTER_TIME_END: &str = "thanos-filter-time-end";
pub const THANOS_FILTER_LABEL: &str = "thanos-filter-label";
pub const THANOS_FILTER_LABEL_VALUE: &str = "thanos-filter-label-value";
pub const THANOS_AGGR_TYPES: &str = "thanos-aggr-types";
pub const MIMIR_PATH: &str = "mimir-path";
pub const MIMIR_TENANT_ID: &str = "mimir-tenant-id";
pub const MIMIR_CONCURRENCY: &str = "mimir-concurrency";
pub const MIMIR_FILTER_TIME_START: &str = "mimir-filter-time-start";
pub const MIMIR_FILTER_TIME_END: &str = "mimir-filter-time-end";
pub const MIMIR_FILTER_LABEL: &str = "mimir-filter-label";
pub const MIMIR_FILTER_LABEL_VALUE: &str = "mimir-filter-label-value";
pub const MIMIR_CREDS_FILE_PATH: &str = "mimir-creds-file-path";
pub const MIMIR_CONFIG_FILE_PATH: &str = "mimir-config-file-path";
pub const MIMIR_CONFIG_PROFILE: &str = "mimir-config-profile";
pub const MIMIR_CUSTOM_S3_ENDPOINT: &str = "mimir-custom-s3-endpoint";
pub const MIMIR_S3_FORCE_PATH_STYLE: &str = "mimir-s3-force-path-style";
pub const MIMIR_S3_TLS_INSECURE_SKIP_VERIFY: &str = "mimir-s3-tls-insecure-skip-verify";
pub const MIMIR_SSEKMS_KEY_ID: &str = "mimir-s3-sse-kms-key-id";
pub const MIMIR_SSE_ALGORITHM: &str = "mimir-s3-sse-algorithm";

/// `os.TempDir`
fn temp_dir() -> String {
    if cfg!(windows) {
        return std::env::temp_dir().display().to_string().trim_end_matches('\\').to_owned();
    }
    std::env::var("TMPDIR").ok().filter(|d| !d.is_empty()).unwrap_or_else(|| "/tmp".to_owned())
}

pub fn prom_flags() -> Vec<Flag> {
    vec![
        Flag::string(PROM_SNAPSHOT, "Path to Prometheus snapshot. Pls see for details https://www.robustperception.io/taking-snapshots-of-prometheus-data").required(),
        Flag::new(PROM_CONCURRENCY, Kind::Int(1), "Number of concurrently running snapshot readers"),
        Flag::string(PROM_FILTER_TIME_START, "The time filter in RFC3339 format to select timeseries with timestamp equal or higher than provided value. E.g. '2020-01-01T20:07:00Z'"),
        Flag::string(PROM_FILTER_TIME_END, "The time filter in RFC3339 format to select timeseries with timestamp equal or lower than provided value. E.g. '2020-01-01T20:07:00Z'"),
        Flag::string(PROM_FILTER_LABEL, "Prometheus label name to filter timeseries by. E.g. '__name__' will filter timeseries by name."),
        Flag::new(PROM_FILTER_LABEL_VALUE, Kind::String(".*".into()), "Prometheus regular expression to filter label from \"prom-filter-label\" flag."),
        Flag::new(PROM_TEMPORARY_DIR_PATH, Kind::String(temp_dir().into()), "Path to directory to be used for temporary files."),
    ]
}

pub fn thanos_flags() -> Vec<Flag> {
    vec![
        Flag::string(THANOS_SNAPSHOT, "Path to Thanos snapshot directory containing raw and/or downsampled blocks.")
            .required(),
        Flag::new(THANOS_CONCURRENCY, Kind::Int(1), "Number of concurrently running snapshot readers"),
        Flag::string(
            THANOS_FILTER_TIME_START,
            "The time filter in RFC3339 format to select timeseries with timestamp equal or higher than provided value. E.g. '2020-01-01T20:07:00Z'",
        ),
        Flag::string(
            THANOS_FILTER_TIME_END,
            "The time filter in RFC3339 format to select timeseries with timestamp equal or lower than provided value. E.g. '2020-01-01T20:07:00Z'",
        ),
        Flag::string(
            THANOS_FILTER_LABEL,
            "Thanos label name to filter timeseries by. E.g. '__name__' will filter timeseries by name.",
        ),
        Flag::new(
            THANOS_FILTER_LABEL_VALUE,
            Kind::String(".*".into()),
            "Thanos regular expression to filter label from \"thanos-filter-label\" flag.",
        ),
        Flag::new(
            THANOS_AGGR_TYPES,
            Kind::Strings(&[]),
            "Aggregate types to import from Thanos downsampled blocks. Supported values: count, sum, min, max, counter. Each aggregate will be imported as a separate metric with the aggregate type as suffix (e.g., metric_name:5m:count). If not specified, all aggregate types will be imported from downsampled blocks.",
        ),
    ]
}

pub fn mimir_flags() -> Vec<Flag> {
    vec![
        Flag::string(MIMIR_PATH, "Path to Mimir storage bucket or local folder.").required(),
        Flag::string(MIMIR_TENANT_ID, "Tenant ID for Mimir storage"),
        Flag::new(MIMIR_CONCURRENCY, Kind::Int(1), "Number of concurrently running block readers"),
        Flag::string(MIMIR_FILTER_TIME_START, "The time filter in RFC3339 format to select timeseries with timestamp equal or higher than provided value. E.g. '2020-01-01T20:07:00Z'").required(),
        Flag::string(MIMIR_FILTER_TIME_END, "The time filter in RFC3339 format to select timeseries with timestamp equal or lower than provided value. E.g. '2020-01-01T20:07:00Z'").required(),
        Flag::string(MIMIR_FILTER_LABEL, "Mimir label name to filter timeseries by. E.g. '__name__' will filter timeseries by name."),
        Flag::new(MIMIR_FILTER_LABEL_VALUE, Kind::String(".*".into()), "Regular expression to filter label from \"mimir-filter-label\" flag."),
        Flag::string(MIMIR_CREDS_FILE_PATH, "Path to file with GCS or S3 credentials. Credentials are loaded from default locations if not set. See https://cloud.google.com/iam/docs/creating-managing-service-account-keys and https://docs.aws.amazon.com/general/latest/gr/aws-security-credentials.html"),
        Flag::string(MIMIR_CONFIG_FILE_PATH, "Path to file with S3 configs. Configs are loaded from default location if not set. See https://docs.aws.amazon.com/general/latest/gr/aws-security-credentials.html"),
        Flag::string(MIMIR_CONFIG_PROFILE, "Profile name for S3 configs. If no set, the value of the environment variable will be loaded (AWS_PROFILE or AWS_DEFAULT_PROFILE), or if both not set, DefaultSharedConfigProfile is used"),
        Flag::string(MIMIR_CUSTOM_S3_ENDPOINT, "Custom S3 endpoint for use with S3-compatible storages (e.g. MinIO). S3 is used if not set"),
        Flag::new(MIMIR_S3_FORCE_PATH_STYLE, Kind::Bool(true), "Prefixing endpoint with bucket name when set false, true by default."),
        Flag::new(MIMIR_S3_TLS_INSECURE_SKIP_VERIFY, Kind::Bool(false), "Whether to skip TLS verification when connecting to the S3 endpoint."),
        Flag::string(MIMIR_SSEKMS_KEY_ID, "SSE KMS Key ID for use with S3-compatible storages."),
        Flag::string(MIMIR_SSE_ALGORITHM, "SSE algorithm for use with S3-compatible storages."),
    ]
}
