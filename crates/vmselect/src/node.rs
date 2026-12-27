//! `main.go`: starting and stopping the node.
use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;

use vm_fs::fs;
use vm_http::{httpserver, netutil, pushmetrics};
use vm_promql::promql::parse_cache;
use vm_promql::promql::rollup_result_cache::{init_rollup_result_cache, stop_rollup_result_cache};
use vm_rpc::vmselectapi;
use vm_runtime::gofmt::Quoted;
use vm_runtime::{appmetrics, buildinfo, clock, envflag, fatalf, flagutil, infof, logger, metrics, procutil, warnf};
use vm_storage::storage::dedup::set_dedup_interval;

use crate::clusternative;
use crate::netstorage::{StorageNodes, init_tmp_blocks_dir};
use crate::product::{
    CACHE_DATA_PATH, CLUSTERNATIVE_LISTEN_ADDR, HTTP_LISTEN_ADDRS, MAX_CONCURRENT_REQUESTS, MIN_SCRAPE_INTERVAL,
    STORAGE_NODES, USE_PROXY_PROTOCOL,
};
use crate::router::{self, Router};

const USAGE: &str = "
vmselect processes incoming queries by fetching the requested data from vmstorage nodes configured via -storageNode.

See the docs at https://docs.victoriametrics.com/victoriametrics/cluster-victoriametrics/ .
";

/// Flags of the linked crates which this program has no use for. The parsers of the ingestion protocols are linked for the pages which
/// debug relabeling and for the Graphite tags.
const UNUSED_FLAGS: &[&str] = &[
    "csvTrimTimestamp",
    "datadog.maxInsertRequestSize",
    "datadog.sanitizeMetricName",
    "graphiteTrimTimestamp",
    "import.maxLineLen",
    "influx.databaseNames",
    "influx.forceStreamMode",
    "influx.maxLineSize",
    "influx.maxRequestSize",
    "influxTrimTimestamp",
    "maxInsertRequestSize",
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

/// The protocols of the parsers which are only linked, too.
const UNUSED_PARSERS: &[&str] = &[
    "clusternative",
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
    "promremotewrite",
    "vmimport",
    "zabbixconnector",
];

/// Shows the same metrics of the linked crates as Go: those of [`UNUSED_PARSERS`] are hidden.
fn register_metrics() {
    metricsql::register_regexp_cache_metrics();
    parse_cache::register_metrics();
    // This registers the metrics of all the linked crates.
    metrics::write_prometheus(&mut String::new());
    let is_unused = |name: &str| {
        name.starts_with("vm_ingestserver_")
            || (name.starts_with("vm_protoparser_") || name.starts_with("vm_rows_invalid_total"))
                && UNUSED_PARSERS.iter().any(|protocol| name.contains(&format!("{{type=\"{protocol}\"")))
    };
    for name in metrics::default_set().list_metric_names() {
        // Go links the parser of the Graphite protocol for the tags, but not its stream parser.
        if is_unused(&name) && name != "vm_rows_invalid_total{type=\"graphite\"}" {
            metrics::unregister_metric(&name);
        }
    }
}

/// The version reported unless `VM_BUILD_VERSION` is set at build time. It names the
/// VictoriaMetrics release this port follows, since clients parse the `vX.Y.Z` part.
const DEFAULT_VERSION: &str = concat!("vmselect-esmetrics-", env!("CARGO_PKG_VERSION"), "-tags-v1.159.0-cluster");

fn elapsed_secs(start: i64) -> f64 {
    (clock::monotonic_nanos() - start) as f64 / 1e9
}

/// Go's `%s` and `%q` of a list.
fn list(items: &[String]) -> String {
    format!("[{}]", items.join(" "))
}

fn quoted_list(items: &[String]) -> String {
    list(&items.iter().map(|s| Quoted(s).to_string()).collect::<Vec<_>>())
}

/// Parses the flags and initializes everything which doesn't depend on the storage nodes. Returns the addresses of the HTTP server.
fn init() -> Vec<String> {
    // This must be done before opening any files or connections.
    let open_files_limit = procutil::raise_open_files_limit();
    buildinfo::set_version(option_env!("VM_BUILD_VERSION").unwrap_or(DEFAULT_VERSION));
    flagutil::remove_flags(UNUSED_FLAGS);
    envflag::parse(USAGE);
    pushmetrics::init_secret_flags();
    router::init_secret_flags();
    buildinfo::init();
    logger::init();
    if let Err(e) = open_files_limit {
        warnf!("cannot raise the limit on the number of open files: {}", e);
    }
    let listen_addrs = match HTTP_LISTEN_ADDRS.get().to_vec() {
        addrs if addrs.is_empty() => vec![":8481".to_owned()],
        addrs => addrs,
    };
    httpserver::check_health(&listen_addrs);
    listen_addrs
}

fn connect_to_nodes(max_concurrent_requests: usize) -> Arc<StorageNodes> {
    let addrs = STORAGE_NODES.get().to_vec();
    infof!("starting netstorage at storageNodes {}", list(&addrs));
    let start = clock::monotonic_nanos();
    set_dedup_interval(*MIN_SCRAPE_INTERVAL.get());
    if addrs.is_empty() {
        fatalf!("missing -storageNode arg");
    }
    if addrs.iter().any(String::is_empty) {
        fatalf!(
            "found empty address of storage node in the -storageNodes flag, please make sure that all -storageNode args are non-empty"
        );
    }
    let mut seen = HashSet::new();
    if let Some(addr) = addrs.iter().find(|&addr| !seen.insert(addr)) {
        fatalf!("found equal addresses of storage nodes in the -storageNodes flag: {}", Quoted(addr));
    }
    netutil::init_concurrent_dial_limit(max_concurrent_requests);
    let nodes = Arc::new(StorageNodes::new(&addrs));
    infof!("started netstorage in {:.3} seconds", elapsed_secs(start));
    nodes
}

fn init_caches(cache_data_path: &str) {
    if cache_data_path.is_empty() {
        init_tmp_blocks_dir("");
        fs::register_path_fs_metrics(&std::env::temp_dir().to_string_lossy());
        init_rollup_result_cache("");
        return;
    }
    let tmp_dir = format!("{cache_data_path}/tmp");
    fs::must_remove_dir_contents(&tmp_dir);
    init_tmp_blocks_dir(&tmp_dir);
    fs::register_path_fs_metrics(&tmp_dir);
    init_rollup_result_cache(format!("{cache_data_path}/rollupResult"));
    appmetrics::must_create_unclean_shutdown_marker(Path::new(cache_data_path));
}

fn start_vmselectapi_server(nodes: &Arc<StorageNodes>) -> Option<vmselectapi::Server> {
    let addr = CLUSTERNATIVE_LISTEN_ADDR.get();
    if addr.is_empty() {
        return None;
    }
    infof!("starting vmselectapi server at {}", Quoted(addr));
    let server = clusternative::new_vmselect_server(addr, Arc::clone(nodes))
        .unwrap_or_else(|e| fatalf!("cannot initialize vmselectapi server: {:#}", e));
    infof!("started vmselectapi server at {}", Quoted(addr));
    Some(server)
}

/// Runs the node until it gets a signal to stop.
pub fn run() {
    let listen_addrs = init();
    let max_concurrent_requests = *MAX_CONCURRENT_REQUESTS.get();
    // Go panics on a negative limit when it creates the channel of this size.
    let max_concurrent_requests = usize::try_from(max_concurrent_requests).unwrap_or_else(|_| {
        fatalf!("-search.maxConcurrentRequests cannot be negative; got {}", max_concurrent_requests)
    });
    let nodes = connect_to_nodes(max_concurrent_requests);
    let cache_data_path = CACHE_DATA_PATH.get().as_str();
    init_caches(cache_data_path);
    let router = Arc::new(Router::new(Arc::clone(&nodes), max_concurrent_requests));
    let vmselectapi_server = start_vmselectapi_server(&nodes);
    register_metrics();

    // Register paths which could be protected by their own -*AuthKey flag.
    httpserver::register_auth_key_protected_paths(router::is_auth_key_protected_path);
    httpserver::serve(
        &listen_addrs,
        router::handler(router),
        httpserver::ServeOptions { use_proxy_protocol: USE_PROXY_PROTOCOL.get().clone(), ..Default::default() },
    );

    pushmetrics::init();
    let signal = procutil::wait_for_sigterm();
    // SIGINT; the only other one is SIGTERM.
    infof!("service received signal {}", if signal == 2 { "interrupt" } else { "terminated" });
    pushmetrics::stop();

    infof!("gracefully shutting down http service at {}", quoted_list(&listen_addrs));
    let start = clock::monotonic_nanos();
    if let Err(e) = httpserver::stop(&listen_addrs) {
        fatalf!("cannot stop http service: {:#}", e);
    }
    infof!("successfully shut down http service in {:.3} seconds", elapsed_secs(start));

    if let Some(server) = vmselectapi_server {
        infof!("stopping vmselectapi server...");
        server.must_stop();
        infof!("stopped vmselectapi server");
    }

    infof!("shutting down neststorage...");
    let start = clock::monotonic_nanos();
    nodes.must_stop();
    if !cache_data_path.is_empty() {
        stop_rollup_result_cache();
        appmetrics::must_remove_unclean_shutdown_marker(Path::new(cache_data_path));
    }
    infof!("successfully stopped netstorage in {:.3} seconds", elapsed_secs(start));

    infof!("the vmselect has been stopped");
}
