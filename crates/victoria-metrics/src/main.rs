//! Port of `app/victoria-metrics`: the single-node VictoriaMetrics binary.
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use vm_app_insert::common::{check_stream_aggr_config, start_ingestion_rate_limiter, stop_ingestion_rate_limiter};
use vm_app_insert::relabel::check_relabel_config;
use vm_app_select::vmselectapi::start_vmselect_server;
use vm_http::{httpserver, pushmetrics};
use vm_promql::promql::rollup_result_cache::{IngestedRow, reset_rollup_result_cache_if_needed};
use vm_runtime::flagutil::{ArrayBool, ArrayString};
use vm_runtime::{appmetrics, buildinfo, cgroup, clock, envflag, fatalf, flag, infof, logger, procutil, warnf};

mod handler;
mod promscrape;
mod self_scraper;

flag!(HTTP_LISTEN_ADDRS: ArrayString, "httpListenAddr", ArrayString::default(),
    "Addresses to listen for incoming http requests. Use unix:/path/to/socket to listen on Unix domain socket. Note that -tls and -httpListenAddr.useProxyProtocol cannot be used with Unix sockets");
flag!(USE_PROXY_PROTOCOL: ArrayBool, "httpListenAddr.useProxyProtocol", ArrayBool::default(),
    "Whether to use proxy protocol for connections accepted at the corresponding -httpListenAddr . See https://www.haproxy.org/download/1.8/doc/proxy-protocol.txt . With enabled proxy protocol http server cannot serve regular /metrics endpoint. Use -pushmetrics.url for metrics pushing");
flag!(DRY_RUN: bool, "dryRun", false,
    "Whether to check config files without running VictoriaMetrics. The following config files are checked: -promscrape.config, -relabelConfig and -streamAggr.config. Unknown config entries aren't allowed in -promscrape.config by default. This can be changed with -promscrape.config.strictParse=false command-line flag");
flag!(MAX_INGESTION_RATE: i64, "maxIngestionRate", 0,
    "The maximum number of samples vmsingle can receive per second. Data ingestion is paused when the limit is exceeded. By default there are no limits on samples ingestion rate.");
flag!(MAX_CONCURRENT_REQUESTS: i64, "search.maxConcurrentRequests", default_max_concurrent_requests(),
    "The maximum number of concurrent search requests. It shouldn't be high, since a single request can saturate all the CPU cores, while many concurrently executed requests may require high amounts of memory. See also -search.maxQueueDuration and -search.maxMemoryPerQuery",
    hint = "2x CPU cores, capped at 16");
flag!(MAX_QUEUE_DURATION: Duration, "search.maxQueueDuration", Duration::from_secs(10),
    "The maximum time the request waits for execution when -search.maxConcurrentRequests limit is reached; see also -search.maxQueryDuration");

const USAGE: &str = "
victoria-metrics is a time series database and monitoring solution.

See the docs at https://docs.victoriametrics.com/victoriametrics/
";

/// A single request can saturate all the CPU cores, so more requests would only contend for them.
fn default_max_concurrent_requests() -> i64 {
    (cgroup::available_cpus() as i64 * 2).min(16)
}

/// A sample of an ingested batch, as the rollup result cache wants it.
struct OldestRow<'a> {
    timestamp: i64,
    describe: &'a dyn Fn() -> String,
}

impl IngestedRow for OldestRow<'_> {
    fn timestamp(&self) -> i64 {
        self.timestamp
    }

    fn describe(&self) -> String {
        (self.describe)()
    }
}

/// Checks the config files for `-dryRun`.
fn check_configs() {
    if let Err(e) = promscrape::check_config() {
        fatalf!("error when checking -promscrape.config: {:#}", e);
    }
    if let Err(e) = check_relabel_config() {
        fatalf!("error when checking -relabelConfig: {:#}", e);
    }
    if let Err(e) = check_stream_aggr_config() {
        fatalf!("error when checking -streamAggr.config: {:#}", e);
    }
    infof!("-promscrape.config is ok; exiting with 0 status code");
}

/// Opens the storage and starts the layers on top of it.
fn start_layers() {
    vm_promql::promql::parse_cache::register_metrics();
    metricsql::register_regexp_cache_metrics();
    vm_encoding::encoding::register_zstd_metrics();
    vm_http::writeconcurrencylimiter::register_metrics();
    vm_http::netutil::register_rejected_conns_metrics();
    let max_concurrent_requests = *MAX_CONCURRENT_REQUESTS.get();
    // Go panics on a negative limit when it creates the channel of this size.
    let concurrency = usize::try_from(max_concurrent_requests).unwrap_or_else(|_| {
        fatalf!("-search.maxConcurrentRequests cannot be negative; got {}", max_concurrent_requests)
    });
    let max_queue_duration = *MAX_QUEUE_DURATION.get();
    vm_app_storage::init(vm_app_storage::InitOptions {
        vmselect_max_concurrent_requests: max_concurrent_requests as isize,
        reset_cache_if_needed: Arc::new(|timestamp, describe| {
            reset_rollup_result_cache_if_needed(&[OldestRow { timestamp, describe }]);
        }),
        start_vmselect_server: Some(start_vmselect_server(concurrency, max_queue_duration)),
    });
    appmetrics::must_create_unclean_shutdown_marker(Path::new(vm_app_storage::data_path()));
    vm_app_select::init(concurrency, max_queue_duration);
    start_ingestion_rate_limiter(*MAX_INGESTION_RATE.get());
    vm_app_insert::init(vm_app_insert::InitOptions { start_promscrape: promscrape::starter() });
}

fn elapsed_secs(start: i64) -> f64 {
    (clock::monotonic_nanos() - start) as f64 / 1e9
}

/// The version reported unless `VM_BUILD_VERSION` is set at build time. It names the
/// VictoriaMetrics release this port follows, since clients parse the `vX.Y.Z` part.
const DEFAULT_VERSION: &str = concat!("victoria-metrics-esmetrics-", env!("CARGO_PKG_VERSION"), "-tags-v1.159.0");

fn main() {
    // This must be done before opening any files or connections.
    let open_files_limit = procutil::raise_open_files_limit();
    buildinfo::set_version(option_env!("VM_BUILD_VERSION").unwrap_or(DEFAULT_VERSION));
    envflag::parse(USAGE);
    pushmetrics::init_secret_flags();
    vm_app_select::init_secret_flags();
    buildinfo::init();
    logger::init();
    if let Err(e) = open_files_limit {
        warnf!("cannot raise the limit on the number of open files: {}", e);
    }

    if *DRY_RUN.get() || promscrape::is_dry_run() {
        check_configs();
        return;
    }

    let mut listen_addrs = HTTP_LISTEN_ADDRS.get().to_vec();
    if listen_addrs.is_empty() {
        listen_addrs.push(":8428".to_owned());
    }
    let shown_addrs = handler::quote_list(&listen_addrs);
    httpserver::check_health(&listen_addrs);
    infof!("starting VictoriaMetrics at {}...", shown_addrs);
    let start = clock::monotonic_nanos();
    start_layers();
    let self_scraper = self_scraper::SelfScraper::start();

    // Register paths which could be protected by their own -*AuthKey flag.
    httpserver::set_heap_profiler(vm_alloc::heap_profile);
    httpserver::register_auth_key_protected_paths(handler::is_auth_key_protected_path);
    httpserver::serve(
        &listen_addrs,
        httpserver::handler(handler::handle),
        httpserver::ServeOptions { use_proxy_protocol: USE_PROXY_PROTOCOL.get().clone(), ..Default::default() },
    );
    infof!("started VictoriaMetrics in {:.3} seconds", elapsed_secs(start));

    pushmetrics::init();
    let signal = procutil::wait_for_sigterm();
    infof!("received signal {}", signal_name(signal));
    pushmetrics::stop();

    if let Some(s) = self_scraper {
        s.stop();
    }

    infof!("gracefully shutting down webservice at {}", shown_addrs);
    let start = clock::monotonic_nanos();
    if let Err(e) = httpserver::stop(&listen_addrs) {
        fatalf!("cannot stop the webservice: {:#}", e);
    }
    infof!("successfully shut down the webservice in {:.3} seconds", elapsed_secs(start));
    stop_ingestion_rate_limiter();
    vm_app_insert::stop();

    // Go stops the storage first. Here the select layer holds references to it.
    vm_app_select::stop();
    vm_app_storage::stop();
    appmetrics::must_remove_unclean_shutdown_marker(Path::new(vm_app_storage::data_path()));

    infof!("the VictoriaMetrics has been stopped in {:.3} seconds", elapsed_secs(start));
}

/// `os.Signal.String` of the signals which stop the program.
fn signal_name(signal: i32) -> &'static str {
    // SIGINT; the only other one is SIGTERM.
    if signal == 2 { "interrupt" } else { "terminated" }
}
