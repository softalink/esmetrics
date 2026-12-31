//! `main.go`: starting and stopping the node.
use std::path::Path;
use std::sync::Arc;

use esm_fs::fs;
use esm_http::{httpserver, pushmetrics};
use esm_protocol::protoparser::protoparserutil::{start_unmarshal_workers, stop_unmarshal_workers};
use esm_rpc::{esinsertapi, esselectapi};
use esm_runtime::gofmt::Quoted;
use esm_runtime::{appmetrics, buildinfo, clock, envflag, fatalf, flagutil, infof, logger, metrics, procutil, warnf};
use esm_storage::timeserieslimits;

use crate::api::VmselectApi;
use crate::common::{start_ingestion_rate_limiter, stop_ingestion_rate_limiter};
use crate::esstorage::VMStorage;
use crate::flags::{data_path, rpc_disable_compression, vmselect_addr};
use crate::open::{elapsed_secs, open_storage};
use crate::product_flags::*;
use crate::routes;

const USAGE: &str = "
esstorage stores time series data obtained from esinsert and returns the requested data to esselect.

See the docs at https://docs.victoriametrics.com/victoriametrics/cluster-victoriametrics/ .
";

/// Flags of the linked crates which this program has no use for: the parsers of other protocols are in the same crate as the one
/// for remote write.
const UNUSED_FLAGS: &[&str] = &[
    "csvTrimTimestamp",
    "datadog.maxInsertRequestSize",
    "datadog.sanitizeMetricName",
    "graphite.sanitizeMetricName",
    "graphiteTrimTimestamp",
    "import.maxLineLen",
    "influx.databaseNames",
    "influx.forceStreamMode",
    "influx.maxLineSize",
    "influx.maxRequestSize",
    "influxTrimTimestamp",
    "newrelic.maxInsertRequestSize",
    "opentelemetry.convertMetricNamesToPrometheus",
    "opentelemetry.ignoreResourceAttributes",
    "opentelemetry.labelNameUnderscoreSanitization",
    "opentelemetry.maxRequestSize",
    "opentelemetry.promoteAllResourceAttributes",
    "opentelemetry.promoteResourceAttributes",
    "opentelemetry.promoteScopeMetadata",
    "opentelemetry.usePrometheusNaming",
    "opentsdbTrimTimestamp",
    "opentsdbhttp.maxInsertRequestSize",
    "opentsdbhttpTrimTimestamp",
    "zabbixconnector.addDuplicateTagsSeparator",
    "zabbixconnector.addEmptyTagsValue",
    "zabbixconnector.addGroupsValue",
    "zabbixconnector.maxLineLen",
];

/// The protocols of these parsers, which are only linked, too.
const UNUSED_PARSERS: &[&str] = &[
    "csvimport",
    "datadogsketches",
    "datadogv1",
    "datadogv2",
    "graphite",
    "influx",
    "native",
    "newrelic",
    "opentelemetry",
    "opentsdb",
    "opentsdbhttp",
    "prometheus",
    "vmimport",
    "zabbixconnector",
];

/// The metrics of the linked crates which Go doesn't show here.
fn is_unused_metric(name: &str) -> bool {
    // Go links the parser of the Prometheus text format, but not its stream parser.
    name != "vm_rows_invalid_total{type=\"prometheus\"}"
        && UNUSED_PARSERS.iter().any(|protocol| name.contains(&format!("{{type=\"{protocol}\"")))
}

/// The version reported unless `VM_BUILD_VERSION` is set at build time. It names the
/// VictoriaMetrics release this port follows, since clients parse the `vX.Y.Z` part.
const DEFAULT_VERSION: &str =
    concat!("vmstorage-esmetrics-", env!("CARGO_PKG_VERSION"), "-tags-v1.159.0-12-gdc941f10-cluster");

/// Parses the flags and initializes everything which doesn't depend on the storage. Returns the addresses of the HTTP server.
fn init() -> Vec<String> {
    // This must be done before opening any files or connections.
    let open_files_limit = procutil::raise_open_files_limit();
    buildinfo::set_version(option_env!("VM_BUILD_VERSION").unwrap_or(DEFAULT_VERSION));
    flagutil::exclude_flags(|name| UNUSED_FLAGS.contains(&name));
    metrics::exclude_metrics(is_unused_metric);
    envflag::parse(USAGE);
    pushmetrics::init_secret_flags();
    buildinfo::init();
    logger::init();
    if let Err(e) = open_files_limit {
        warnf!("cannot raise the limit on the number of open files: {}", e);
    }
    timeserieslimits::must_init(
        usize::try_from(*MAX_LABELS_PER_TIMESERIES.get()).unwrap_or(0),
        *MAX_LABEL_NAME_LEN.get(),
        *MAX_LABEL_VALUE_LEN.get(),
    );
    let listen_addrs = match HTTP_LISTEN_ADDRS.get().to_vec() {
        addrs if addrs.is_empty() => vec![":8482".to_owned()],
        addrs => addrs,
    };
    httpserver::check_health(&listen_addrs);
    listen_addrs
}

fn start_vminsert_server(vms: &Arc<VMStorage>) -> esinsertapi::Server {
    let addr = VMINSERT_ADDR.get();
    let api = Arc::clone(vms) as Arc<dyn esinsertapi::Api>;
    esinsertapi::Server::new(addr, *VMINSERT_CONNS_SHUTDOWN_DURATION.get(), "vminsert", api)
        .unwrap_or_else(|e| fatalf!("cannot create a server with -vminsertAddr={}: {:#}", addr, e))
}

fn start_vmselect_server(vms: &Arc<VMStorage>, max_concurrent_requests: usize) -> esselectapi::Server {
    let limits = esselectapi::Limits {
        max_concurrent_requests,
        max_concurrent_requests_flag_name: "search.maxConcurrentRequests",
        max_queue_duration: *VMSELECT_MAX_QUEUE_DURATION.get(),
        max_queue_duration_flag_name: "search.maxQueueDuration",
    };
    let api = Box::new(VmselectApi(Arc::clone(vms)));
    esselectapi::Server::new(vmselect_addr(), api, limits, rpc_disable_compression())
        .unwrap_or_else(|e| fatalf!("cannot create a server with -vmselectAddr={}: {:#}", vmselect_addr(), e))
}

/// Runs the node until it gets a signal to stop.
pub fn run() {
    let listen_addrs = init();
    let max_concurrent_requests = *VMSELECT_MAX_CONCURRENT_REQUESTS.get();
    // Go panics on a negative limit when it creates the channel of this size.
    let concurrency = usize::try_from(max_concurrent_requests).unwrap_or_else(|_| {
        fatalf!("-search.maxConcurrentRequests cannot be negative; got {}", max_concurrent_requests)
    });
    let (vms, storage_metrics) = open_storage(|s| VMStorage::new(s, max_concurrent_requests as isize));
    start_ingestion_rate_limiter(*MAX_INGESTION_RATE.get());
    appmetrics::must_create_unclean_shutdown_marker(Path::new(data_path()));

    start_unmarshal_workers();
    let esinsert_server = start_vminsert_server(&vms);
    let esselect_server = start_vmselect_server(&vms, concurrency);

    metricsql::register_regexp_cache_metrics();
    // Register paths which could be protected by their own -*AuthKey flag.
    httpserver::register_auth_key_protected_paths(routes::is_auth_key_protected_path);
    let handler_vms = Arc::clone(&vms);
    httpserver::serve(
        &listen_addrs,
        httpserver::handler(move |w, r| routes::handle(&handler_vms, w, r)),
        httpserver::ServeOptions { use_proxy_protocol: USE_PROXY_PROTOCOL.get().clone(), ..Default::default() },
    );

    pushmetrics::init();
    let signal = procutil::wait_for_sigterm();
    // SIGINT; the only other one is SIGTERM.
    infof!("service received signal {}", if signal == 2 { "interrupt" } else { "terminated" });
    pushmetrics::stop();
    stop_ingestion_rate_limiter();

    infof!("gracefully shutting down http service at {}", Quoted(&format!("[{}]", listen_addrs.join(" "))));
    let start = clock::monotonic_nanos();
    if let Err(e) = httpserver::stop(&listen_addrs) {
        fatalf!("cannot stop http service: {:#}", e);
    }
    infof!("successfully shut down http service in {:.3} seconds", elapsed_secs(start));

    infof!("gracefully shutting down the service");
    let start = clock::monotonic_nanos();
    // Deregister storage metrics.
    metrics::unregister_set(&storage_metrics, true);
    esselect_server.must_stop();
    esinsert_server.must_stop();
    // The acknowledged blocks must reach the storage before it is closed.
    stop_unmarshal_workers();
    infof!("successfully shut down the service in {:.3} seconds", elapsed_secs(start));

    infof!("gracefully closing the storage at {}", data_path());
    let start = clock::monotonic_nanos();
    vms.stop();
    infof!("successfully closed the storage in {:.3} seconds", elapsed_secs(start));

    fs::must_stop_dir_remover();
    appmetrics::must_remove_unclean_shutdown_marker(Path::new(data_path()));
    infof!("the esstorage has been stopped");
}
