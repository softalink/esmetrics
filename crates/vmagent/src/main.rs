//! `app/vmagent`: collects metrics and sends them to remote storage systems.
use std::io::Read;
use std::sync::Arc;

use vm_http::{httpserver, pushmetrics};
use vm_protocol::ingestserver::{self, InsertHandler};
use vm_protocol::protoparser::opentelemetry::stream::init_decode_options;
use vm_protocol::protoparser::protoparserutil::{start_unmarshal_workers, stop_unmarshal_workers};
use vm_runtime::flagutil::{ArrayBool, ArrayString, Flag};
use vm_runtime::gofmt::Quoted;
use vm_runtime::{buildinfo, clock, envflag, fatalf, flag, flagutil, infof, logger, procutil, warnf};
use vm_storage::timeserieslimits;
use vmagent::{graphite, influx, opentsdb, remotewrite, routes};

flag!(HTTP_LISTEN_ADDRS: ArrayString, "httpListenAddr", ArrayString::default(),
    "Address to listen for incoming http requests. Set this flag to empty value in order to disable listening on any port. This mode may be useful for running multiple vmagent instances on the same server. Note that /targets and /metrics pages aren't available if -httpListenAddr=''. Use unix:/path/to/socket to listen on Unix domain socket. Note that -tls and -httpListenAddr.useProxyProtocol cannot be used with Unix sockets");
flag!(USE_PROXY_PROTOCOL: ArrayBool, "httpListenAddr.useProxyProtocol", ArrayBool::default(),
    "Whether to use proxy protocol for connections accepted at the corresponding -httpListenAddr . See https://www.haproxy.org/download/1.8/doc/proxy-protocol.txt . With enabled proxy protocol http server cannot serve regular /metrics endpoint. Use -pushmetrics.url for metrics pushing");
flag!(INFLUX_LISTEN_ADDR: String, "influxListenAddr", String::new(),
    "TCP and UDP address to listen for InfluxDB line protocol data. Usually :8089 must be set. Doesn't work if empty. This flag isn't needed when ingesting data over HTTP - just send it to http://<vmagent>:8429/write . See also -influxListenAddr.useProxyProtocol");
flag!(INFLUX_USE_PROXY_PROTOCOL: bool, "influxListenAddr.useProxyProtocol", false,
    "Whether to use proxy protocol for connections accepted at -influxListenAddr . See https://www.haproxy.org/download/1.8/doc/proxy-protocol.txt");
flag!(GRAPHITE_LISTEN_ADDR: String, "graphiteListenAddr", String::new(),
    "TCP and UDP address to listen for Graphite plaintext data. Usually :2003 must be set. Doesn't work if empty. See also -graphiteListenAddr.useProxyProtocol");
flag!(GRAPHITE_USE_PROXY_PROTOCOL: bool, "graphiteListenAddr.useProxyProtocol", false,
    "Whether to use proxy protocol for connections accepted at -graphiteListenAddr . See https://www.haproxy.org/download/1.8/doc/proxy-protocol.txt");
flag!(OPENTSDB_LISTEN_ADDR: String, "opentsdbListenAddr", String::new(),
    "TCP and UDP address to listen for OpenTSDB metrics. Telnet put messages and HTTP /api/put messages are simultaneously served on TCP port. Usually :4242 must be set. Doesn't work if empty. See also -opentsdbListenAddr.useProxyProtocol");
flag!(OPENTSDB_USE_PROXY_PROTOCOL: bool, "opentsdbListenAddr.useProxyProtocol", false,
    "Whether to use proxy protocol for connections accepted at -opentsdbListenAddr . See https://www.haproxy.org/download/1.8/doc/proxy-protocol.txt");
flag!(OPENTSDB_HTTP_LISTEN_ADDR: String, "opentsdbHTTPListenAddr", String::new(),
    "TCP address to listen for OpenTSDB HTTP put requests. Usually :4242 must be set. Doesn't work if empty. See also -opentsdbHTTPListenAddr.useProxyProtocol");
flag!(OPENTSDB_HTTP_USE_PROXY_PROTOCOL: bool, "opentsdbHTTPListenAddr.useProxyProtocol", false,
    "Whether to use proxy protocol for connections accepted at -opentsdbHTTPListenAddr . See https://www.haproxy.org/download/1.8/doc/proxy-protocol.txt");
flag!(DRY_RUN: bool, "dryRun", false,
    "Whether to check config files without running vmagent. The following files are checked: -promscrape.config, -remoteWrite.relabelConfig, -remoteWrite.urlRelabelConfig, -remoteWrite.streamAggr.config . Unknown config entries aren't allowed in -promscrape.config by default. This can be changed by passing -promscrape.config.strictParse=false command-line flag");
flag!(MAX_LABELS_PER_TIMESERIES: i64, "maxLabelsPerTimeseries", 0,
    "The maximum number of labels per time series to be accepted. Series with superfluous labels are ignored. In this case the vm_rows_ignored_total{reason=\"too_many_labels\"} metric at /metrics page is incremented");
flag!(MAX_LABEL_NAME_LEN: i64, "maxLabelNameLen", 0,
    "The maximum length of label names in the accepted time series. Series with longer label name are ignored. In this case the vm_rows_ignored_total{reason=\"too_long_label_name\"} metric at /metrics page is incremented");
flag!(MAX_LABEL_VALUE_LEN: i64, "maxLabelValueLen", 0,
    "The maximum length of label values in the accepted time series. Series with longer label value are ignored. In this case the vm_rows_ignored_total{reason=\"too_long_label_value\"} metric at /metrics page is incremented");

const USAGE: &str = "
vmagent collects metrics data via popular data ingestion protocols and routes it to VictoriaMetrics.

See the docs at https://docs.victoriametrics.com/victoriametrics/vmagent/ .
";

/// The version reported unless `VM_BUILD_VERSION` is set at build time. It names the
/// VictoriaMetrics release this port follows, since clients parse the `vX.Y.Z` part.
const DEFAULT_VERSION: &str = concat!("vmagent-esmetrics-", env!("CARGO_PKG_VERSION"), "-tags-v1.159.0");

type Stopper = Box<dyn FnOnce()>;

fn handler(f: fn(&mut dyn Read) -> anyhow::Result<()>) -> InsertHandler {
    Arc::new(f)
}

/// Starts the servers for the protocols which don't use `-httpListenAddr`. Returns the functions
/// which stop them.
fn start_ingest_servers() -> Vec<Stopper> {
    let mut servers: Vec<Stopper> = Vec::new();
    let addr = INFLUX_LISTEN_ADDR.get();
    if !addr.is_empty() {
        let handler = handler(|r| influx::insert_handler_for_reader(r));
        let s = ingestserver::influx::must_start(addr, *INFLUX_USE_PROXY_PROTOCOL.get(), handler);
        servers.push(Box::new(move || s.must_stop()));
    }
    let addr = GRAPHITE_LISTEN_ADDR.get();
    if !addr.is_empty() {
        let handler = handler(|r| graphite::insert_handler(r));
        let s = ingestserver::graphite::must_start(addr, *GRAPHITE_USE_PROXY_PROTOCOL.get(), handler);
        servers.push(Box::new(move || s.must_stop()));
    }
    let addr = OPENTSDB_LISTEN_ADDR.get();
    if !addr.is_empty() {
        let handler = handler(|r| opentsdb::insert_handler(r));
        let http_handler = Arc::new(routes::handle_opentsdb_http);
        let s = ingestserver::opentsdb::must_start(addr, *OPENTSDB_USE_PROXY_PROTOCOL.get(), &handler, http_handler);
        servers.push(Box::new(move || s.must_stop()));
    }
    let addr = OPENTSDB_HTTP_LISTEN_ADDR.get();
    if !addr.is_empty() {
        let http_handler = Arc::new(routes::handle_opentsdb_http);
        let s = ingestserver::opentsdbhttp::must_start(addr, *OPENTSDB_HTTP_USE_PROXY_PROTOCOL.get(), http_handler);
        servers.push(Box::new(move || s.must_stop()));
    }
    servers
}

/// Checks the config files for `-dryRun`.
fn check_configs() {
    if let Err(e) = vm_promscrape::check_config() {
        fatalf!("error when checking -promscrape.config: {:#}", e);
    }
    if let Err(e) = remotewrite::check_relabel_configs() {
        fatalf!("error when checking relabel configs: {:#}", e);
    }
    if let Err(e) = remotewrite::check_stream_aggr_configs() {
        fatalf!("error when checking -streamAggr.config and -remoteWrite.streamAggr.config: {:#}", e);
    }
    infof!("all the configs are ok; exiting with 0 status code");
}

fn elapsed_secs(start: i64) -> f64 {
    (clock::monotonic_nanos() - start) as f64 / 1e9
}

/// `%q` of a string slice in Go's log messages: the logger turns the slice into a string first.
fn quote_list(items: &[String]) -> String {
    Quoted(&format!("[{}]", items.join(" "))).to_string()
}

fn limit(flag: &Flag<i64>) -> usize {
    usize::try_from(*flag.get()).unwrap_or(0)
}

fn main() {
    // This must be done before opening any files or connections.
    let open_files_limit = procutil::raise_open_files_limit();
    buildinfo::set_version(option_env!("VM_BUILD_VERSION").unwrap_or(DEFAULT_VERSION));
    // This is for connections between the components of the cluster version.
    flagutil::remove_flags(&["rpc.handshakeTimeout"]);
    envflag::parse(USAGE);
    remotewrite::init_secret_flags();
    pushmetrics::init_secret_flags();
    buildinfo::init();
    logger::init();
    if let Err(e) = open_files_limit {
        warnf!("cannot raise the limit on the number of open files: {}", e);
    }
    metricsql::register_regexp_cache_metrics();
    vm_encoding::encoding::register_zstd_metrics();
    vm_http::writeconcurrencylimiter::register_metrics();
    init_decode_options();
    timeserieslimits::init(limit(&MAX_LABELS_PER_TIMESERIES), limit(&MAX_LABEL_NAME_LEN), limit(&MAX_LABEL_VALUE_LEN));

    if vm_promscrape::is_dry_run() {
        if let Err(e) = vm_promscrape::check_config() {
            fatalf!("error when checking -promscrape.config: {:#}", e);
        }
        infof!("-promscrape.config is ok; exiting with 0 status code");
        return;
    }
    if *DRY_RUN.get() {
        check_configs();
        return;
    }

    let mut listen_addrs = HTTP_LISTEN_ADDRS.get().to_vec();
    if listen_addrs.is_empty() {
        listen_addrs.push(":8429".to_owned());
    }
    httpserver::check_health(&listen_addrs);
    let shown_addrs = quote_list(&listen_addrs);
    infof!("starting vmagent at {}...", shown_addrs);
    let start = clock::monotonic_nanos();
    remotewrite::start_ingestion_rate_limiter();
    remotewrite::init();
    start_unmarshal_workers();
    let ingest_servers = start_ingest_servers();
    vm_promscrape::init(Arc::new(remotewrite::push_drop_samples_on_failure));

    // Register paths which could be protected by their own -*AuthKey flag.
    httpserver::set_heap_profiler(vm_alloc::heap_profile);
    httpserver::register_auth_key_protected_paths(routes::is_auth_key_protected_path);
    httpserver::serve(
        &listen_addrs,
        httpserver::handler(routes::handle),
        httpserver::ServeOptions { use_proxy_protocol: USE_PROXY_PROTOCOL.get().clone(), ..Default::default() },
    );
    infof!("started vmagent in {:.3} seconds", elapsed_secs(start));

    pushmetrics::init();
    let signal = procutil::wait_for_sigterm();
    // SIGINT; the only other one is SIGTERM.
    infof!("received signal {}", if signal == 2 { "interrupt" } else { "terminated" });
    remotewrite::stop_ingestion_rate_limiter();
    pushmetrics::stop();

    let start = clock::monotonic_nanos();
    infof!("gracefully shutting down webservice at {}", shown_addrs);
    if let Err(e) = httpserver::stop(&listen_addrs) {
        fatalf!("cannot stop the webservice: {:#}", e);
    }
    infof!("successfully shut down the webservice in {:.3} seconds", elapsed_secs(start));

    vm_promscrape::stop();
    for stop in ingest_servers {
        stop();
    }
    stop_unmarshal_workers();
    remotewrite::stop();
    infof!("successfully stopped vmagent in {:.3} seconds", elapsed_secs(start));
}
