//! The actions of the commands.
use std::fs::File;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Context as _, Result, anyhow, bail};
use esm_http::client::Client as HttpClient;
use esm_http::httputil::check_url;
use esm_http::promauth::new_tls_config;
use esm_protocol::protoparser::native::stream::{self, BlockError};
use esm_protocol::protoparser::protoparserutil::start_unmarshal_workers;
use esm_runtime::redact;
use esm_storage::storage::native_block::NativeBlock;
use esm_storage::storage::time::TimeRange;
use parking_lot::Mutex;

use super::flags::*;
use super::influx::InfluxProcessor;
use super::opentsdb::OtsdbProcessor;
use super::prometheus::PrometheusProcessor;
use super::remoteread::RemoteReadProcessor;
use super::thanos::ThanosProcessor;
use super::vm_native::{Stats, VmNativeProcessor};
use super::{backoff, main_context, new_auth_config, new_importer, tls_transport};
use crate::cli::{Context, exit};
use crate::secrets::Masker;
use crate::stdlog::println;
use crate::thanos::AggrType;
use crate::{influx, logf, mimir, native, opentsdb, prometheus, remoteread, thanos};

pub fn opentsdb(c: &Context) -> Result<()> {
    println("OpenTSDB import mode");
    let addr = c.string(OTSDB_ADDR);
    check_url(&addr).with_context(|| format!("invalid -{OTSDB_ADDR}"))?;
    let tls_flags = [OTSDB_CERT_FILE, OTSDB_KEY_FILE, OTSDB_CA_FILE, OTSDB_SERVER_NAME, OTSDB_INSECURE_SKIP_VERIFY];
    let transport = tls_transport(c, tls_flags, "vmctl_opentsdb")
        .with_context(|| format!("failed to create transport for -{OTSDB_ADDR}={:?}", redact::url(&addr)))?;
    let client = opentsdb::Client::new(opentsdb::Config {
        addr,
        limit: c.int(OTSDB_QUERY_LIMIT),
        offset: c.int(OTSDB_OFFSET_DAYS),
        hard_ts: c.int(OTSDB_HARD_TS_START),
        retentions: c.strings(OTSDB_RETENTIONS),
        filters: c.strings(OTSDB_FILTERS),
        normalize: c.bool(OTSDB_NORMALIZE),
        msecs_time: c.bool(OTSDB_MSECS_TIME),
        transport,
    });
    let processor = OtsdbProcessor {
        client: Arc::new(client.context("failed to create opentsdb client")?),
        importer: new_importer(c, false)?,
        concurrency: c.int(OTSDB_CONCURRENCY),
        is_verbose: c.bool(GLOBAL_VERBOSE),
    };
    processor.run(main_context())
}

pub fn influx(c: &Context) -> Result<()> {
    println("InfluxDB import mode");
    let tls_config = new_tls_config(
        &c.string(INFLUX_CERT_FILE),
        &c.string(INFLUX_KEY_FILE),
        &c.string(INFLUX_CA_FILE),
        &c.string(INFLUX_SERVER_NAME),
        c.bool(INFLUX_INSECURE_SKIP_VERIFY),
    )
    .context("failed to create TLS Config")?;
    let client = influx::Client::new(influx::Config {
        addr: c.string(INFLUX_ADDR),
        username: c.string(INFLUX_USER),
        password: c.string(INFLUX_PASSWORD),
        database: c.string(INFLUX_DB),
        retention: c.string(INFLUX_RETENTION),
        chunk_size: c.int(INFLUX_CHUNK_SIZE),
        filter_series: c.string(INFLUX_FILTER_SERIES),
        filter_time_start: c.string(INFLUX_FILTER_TIME_START),
        filter_time_end: c.string(INFLUX_FILTER_TIME_END),
        tls_config,
    });
    let processor = InfluxProcessor {
        client: client.context("failed to create influx client")?,
        importer: new_importer(c, true)?,
        concurrency: c.int(INFLUX_CONCURRENCY),
        separator: c.string(INFLUX_MEASUREMENT_FIELD_SEPARATOR),
        skip_db_label: c.bool(INFLUX_SKIP_DATABASE_LABEL),
        prom_mode: c.bool(INFLUX_PROMETHEUS_MODE),
        is_verbose: c.bool(GLOBAL_VERBOSE),
    };
    processor.run(main_context())
}

pub fn remote_read(c: &Context) -> Result<()> {
    println("Remote-read import mode");
    let addr = c.string(REMOTE_READ_SRC_ADDR);
    check_url(&addr).with_context(|| format!("invalid -{REMOTE_READ_SRC_ADDR}"))?;
    let tls_flags = [
        REMOTE_READ_CERT_FILE,
        REMOTE_READ_KEY_FILE,
        REMOTE_READ_CA_FILE,
        REMOTE_READ_SERVER_NAME,
        REMOTE_READ_INSECURE_SKIP_VERIFY,
    ];
    let transport = tls_transport(c, tls_flags, "vmctl_remoteread")
        .with_context(|| format!("failed to create transport for -{REMOTE_READ_SRC_ADDR}={:?}", redact::url(&addr)))?;
    // Backwards compatible default values if none provided by user
    let mut label_names = c.strings(REMOTE_READ_FILTER_LABEL);
    let mut label_values = c.strings(REMOTE_READ_FILTER_LABEL_VALUE);
    if label_names.is_empty() && label_values.is_empty() {
        label_names = vec!["__name__".to_owned()];
        label_values = vec![".*".to_owned()];
    }
    let src = remoteread::Client::new(remoteread::Config {
        addr,
        transport,
        username: c.string(REMOTE_READ_USER),
        password: c.string(REMOTE_READ_PASSWORD),
        timeout: c.duration(REMOTE_READ_HTTP_TIMEOUT),
        use_stream: c.bool(REMOTE_READ_USE_STREAM),
        headers: c.string(REMOTE_READ_HEADERS),
        label_names,
        label_values,
        disable_path_append: c.bool(REMOTE_READ_DISABLE_PATH_APPEND),
    });
    let processor = RemoteReadProcessor {
        src: src.context("error create remote read client")?,
        dst: new_importer(c, false)?,
        time_start: c
            .timestamp(REMOTE_READ_FILTER_TIME_START)
            .ok_or_else(|| anyhow!("missing -{REMOTE_READ_FILTER_TIME_START}"))?,
        time_end: c.timestamp(REMOTE_READ_FILTER_TIME_END),
        chunk: c.string(REMOTE_READ_STEP_INTERVAL),
        time_reverse: c.bool(REMOTE_READ_FILTER_TIME_REVERSE),
        concurrency: c.int(REMOTE_READ_CONCURRENCY),
        is_verbose: c.bool(GLOBAL_VERBOSE),
    };
    processor.run(main_context())
}

pub fn prometheus(c: &Context) -> Result<()> {
    println("Prometheus import mode");
    let importer = new_importer(c, true)?;
    let client = prometheus::Client::new(prometheus::Config {
        snapshot: c.string(PROM_SNAPSHOT),
        temporary_dir: c.string(PROM_TEMPORARY_DIR_PATH),
        time_min: c.string(PROM_FILTER_TIME_START),
        time_max: c.string(PROM_FILTER_TIME_END),
        label: c.string(PROM_FILTER_LABEL),
        label_value: c.string(PROM_FILTER_LABEL_VALUE),
    });
    let processor = PrometheusProcessor {
        client: client.context("failed to create prometheus client")?,
        importer,
        concurrency: c.int(PROM_CONCURRENCY),
        is_verbose: c.bool(GLOBAL_VERBOSE),
    };
    processor.run(main_context())
}

pub fn mimir(c: &Context) -> Result<()> {
    println("Mimir import mode");
    let importer = new_importer(c, true)?;
    let cfg = mimir::Config {
        path: c.string(MIMIR_PATH),
        tenant_id: c.string(MIMIR_TENANT_ID),
        time_min: c.string(MIMIR_FILTER_TIME_START),
        time_max: c.string(MIMIR_FILTER_TIME_END),
        label: c.string(MIMIR_FILTER_LABEL),
        label_value: c.string(MIMIR_FILTER_LABEL_VALUE),
        creds_file_path: c.string(MIMIR_CREDS_FILE_PATH),
        config_file_path: c.string(MIMIR_CONFIG_FILE_PATH),
        config_profile: c.string(MIMIR_CONFIG_PROFILE),
        custom_s3_endpoint: c.string(MIMIR_CUSTOM_S3_ENDPOINT),
        s3_force_path_style: c.bool(MIMIR_S3_FORCE_PATH_STYLE),
        s3_tls_insecure_skip_verify: c.bool(MIMIR_S3_TLS_INSECURE_SKIP_VERIFY),
        sse_kms_key_id: c.string(MIMIR_SSEKMS_KEY_ID),
        sse_algorithm: c.string(MIMIR_SSE_ALGORITHM),
    };
    let processor = PrometheusProcessor {
        client: mimir::Client::new(main_context(), cfg).context("failed to create mimir client")?,
        importer,
        concurrency: c.int(MIMIR_CONCURRENCY),
        is_verbose: c.bool(GLOBAL_VERBOSE),
    };
    processor.run(main_context())
}

pub fn thanos(c: &Context) -> Result<()> {
    println("Thanos import mode");
    let importer = new_importer(c, true)?;
    let client = thanos::Client::new(thanos::Config {
        snapshot: c.string(THANOS_SNAPSHOT),
        time_min: c.string(THANOS_FILTER_TIME_START),
        time_max: c.string(THANOS_FILTER_TIME_END),
        label: c.string(THANOS_FILTER_LABEL),
        label_value: c.string(THANOS_FILTER_LABEL_VALUE),
    });
    let client = client.context("failed to create thanos client")?;
    let aggr_types = c.strings(THANOS_AGGR_TYPES);
    let aggr_types = aggr_types
        .iter()
        .map(|s| AggrType::parse(s).with_context(|| format!("failed to parse aggregate type {s:?}")))
        .collect::<Result<_>>()?;
    let processor = ThanosProcessor {
        client: Arc::new(client),
        importer,
        concurrency: c.int(THANOS_CONCURRENCY),
        is_verbose: c.bool(GLOBAL_VERBOSE),
        aggr_types,
    };
    processor.run(main_context())
}

/// The names of the flags of the source or of the destination.
struct NativeFlags {
    kind: &'static str,
    addr: &'static str,
    /// The user, the password, the bearer token and the headers.
    auth: [&'static str; 4],
    /// The certificate, its key, the CA, the name of the server and whether to skip the verification.
    tls: [&'static str; 5],
    metrics_prefix: &'static str,
}

const NATIVE_SRC_FLAGS: NativeFlags = NativeFlags {
    kind: "source",
    addr: VM_NATIVE_SRC_ADDR,
    auth: [VM_NATIVE_SRC_USER, VM_NATIVE_SRC_PASSWORD, VM_NATIVE_SRC_BEARER_TOKEN, VM_NATIVE_SRC_HEADERS],
    tls: [
        VM_NATIVE_SRC_CERT_FILE,
        VM_NATIVE_SRC_KEY_FILE,
        VM_NATIVE_SRC_CA_FILE,
        VM_NATIVE_SRC_SERVER_NAME,
        VM_NATIVE_SRC_INSECURE_SKIP_VERIFY,
    ],
    metrics_prefix: "vmctl_src",
};

const NATIVE_DST_FLAGS: NativeFlags = NativeFlags {
    kind: "destination",
    addr: VM_NATIVE_DST_ADDR,
    auth: [VM_NATIVE_DST_USER, VM_NATIVE_DST_PASSWORD, VM_NATIVE_DST_BEARER_TOKEN, VM_NATIVE_DST_HEADERS],
    tls: [
        VM_NATIVE_DST_CERT_FILE,
        VM_NATIVE_DST_KEY_FILE,
        VM_NATIVE_DST_CA_FILE,
        VM_NATIVE_DST_SERVER_NAME,
        VM_NATIVE_DST_INSECURE_SKIP_VERIFY,
    ],
    metrics_prefix: "vmctl_dst",
};

fn native_client(
    c: &Context,
    flags: &NativeFlags,
    extra_labels: Vec<String>,
    concurrency: usize,
) -> Result<native::Client> {
    let addr = c.string(flags.addr).trim_matches('/').to_owned();
    let [username, password, bearer_token, headers] = flags.auth.map(|name| c.string(name));
    let auth_cfg = new_auth_config(&username, &password, &bearer_token, &headers)
        .with_context(|| format!("error initialize auth config for {}: {}", flags.kind, redact::url(&addr)))?;
    let mut transport = tls_transport(c, flags.tls, flags.metrics_prefix).context("failed to create TLS Config")?;
    transport.disable_keep_alives = c.bool(VM_NATIVE_DISABLE_HTTP_KEEP_ALIVE);
    // Keep an idle connection per worker to reduce connections churn.
    transport.max_idle_conns_per_host = concurrency;
    Ok(native::Client {
        masker: Masker::new(&addr, &username, &password, &bearer_token, &headers),
        auth_cfg,
        addr,
        extra_labels,
        http_client: HttpClient::new(Arc::new(transport)),
    })
}

pub fn vm_native(c: &Context) -> Result<()> {
    println("VictoriaMetrics Native import mode");
    if c.string(VM_NATIVE_FILTER_MATCH).is_empty() {
        bail!("flag {VM_NATIVE_FILTER_MATCH:?} can't be empty");
    }
    let backoff = backoff(c, [VM_NATIVE_BACKOFF_RETRIES, VM_NATIVE_BACKOFF_FACTOR, VM_NATIVE_BACKOFF_MIN_DURATION])?;
    let concurrency = usize::try_from(c.int(VM_CONCURRENCY)).unwrap_or(1).max(1);
    let processor = VmNativeProcessor {
        rate_limit: c.int(VM_RATE_LIMIT),
        inter_cluster: c.bool(VM_INTER_CLUSTER),
        filter: native::Filter {
            match_: c.string(VM_NATIVE_FILTER_MATCH),
            time_start: c.string(VM_NATIVE_FILTER_TIME_START),
            time_end: c.string(VM_NATIVE_FILTER_TIME_END),
            chunk: c.string(VM_NATIVE_STEP_INTERVAL),
            time_reverse: c.bool(VM_NATIVE_FILTER_TIME_REVERSE),
        },
        src: native_client(c, &NATIVE_SRC_FLAGS, Vec::new(), concurrency)?,
        dst: native_client(c, &NATIVE_DST_FLAGS, c.strings(VM_EXTRA_LABEL), concurrency)?,
        backoff,
        stats: Mutex::new(Stats::new()),
        concurrency,
        disable_per_metric_requests: c.bool(VM_NATIVE_DISABLE_PER_METRIC_MIGRATION),
        is_native: !c.bool(VM_NATIVE_DISABLE_BINARY_PROTOCOL),
        state_dir: c.string(STATE_DIR),
        src_headers: c.string(VM_NATIVE_SRC_HEADERS),
        dst_headers: c.string(VM_NATIVE_DST_HEADERS),
    };
    processor.run(main_context())
}

pub fn verify_block(c: &Context) -> Result<()> {
    start_unmarshal_workers();
    let path = c.args.first().map(String::as_str).unwrap_or_default();
    let encoding = if c.bool("gunzip") { "gzip" } else { "" };
    if path.is_empty() {
        return Err(exit("you must provide path for exported data block".to_owned(), 1));
    }
    logf!("verifying block at path={path:?}");
    let file = File::open(path)
        .map_err(|e| exit(format!("cannot open exported block at path={path:?}: open {path}: {e}"), 1))?;
    let blocks_count = Arc::new(AtomicU64::new(0));
    let counter = Arc::clone(&blocks_count);
    let result = stream::parse(file, encoding, move |block| {
        let tr = block.time_range;
        let tr = TimeRange { min_timestamp: tr.min_timestamp, max_timestamp: tr.max_timestamp };
        // The parser leaves decoding to the callback.
        let decoded = NativeBlock::decode(block.metric_name, block.data, tr).map_err(BlockError::Parse)?;
        counter.fetch_add(1, Ordering::Relaxed);
        Ok(decoded.values.len())
    });
    let blocks_count = blocks_count.load(Ordering::Relaxed);
    result.map_err(|e| exit(format!("cannot parse block at path={path:?}, blocksCount={blocks_count}: {e:#}"), 1))?;
    logf!("successfully verified block at path={path:?}, blockCount={blocks_count}");
    Ok(())
}
