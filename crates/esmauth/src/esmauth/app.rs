//! Starting and stopping the vmauth process.
use std::sync::Arc;

// Declares the flags about files, which Go's vmauth has too.
use esm_fs as _;
use esm_http::{httpserver, pushmetrics};
use esm_runtime::gofmt::Quoted;
use esm_runtime::{
    buildinfo, clock, envflag, fatalf, flagutil, infof, logger, metrics, panicf, procutil, redact, warnf,
};
use esm_util::fasttime;

use super::flags;
use super::metrics::{CONFIG_SUCCESS, CONFIG_TIMESTAMP};
use super::proxy::{Gateway, Options};

const USAGE: &str = "
esmauth authenticates and authorizes incoming requests and proxies them to EsMetrics components or any other HTTP backends.

See the docs at https://docs.victoriametrics.com/victoriametrics/vmauth/ .
";

/// The version reported unless `VM_BUILD_VERSION` is set at build time.
const DEFAULT_VERSION: &str = concat!("vmauth-esmetrics-", env!("CARGO_PKG_VERSION"), "-tags-v1.159.0-12-gdc941f10");

fn elapsed_secs(start: i64) -> f64 {
    (clock::monotonic_nanos() - start) as f64 / 1e9
}

/// Checks the config for `-dryRun`.
fn check_config(gateway: &Gateway) {
    if flags::AUTH_CONFIG_PATH.get().is_empty() {
        fatalf!("missing required `-auth.config` command-line flag");
    }
    if let Err(err) = gateway.reload_auth_config() {
        let path = redact::url(flags::AUTH_CONFIG_PATH.get());
        fatalf!("failed to parse {}: {:#}", Quoted(&path), err);
    }
}

/// Go's `%q` for the value of a list flag.
fn quote_list(items: &[String]) -> String {
    Quoted(&format!("[{}]", items.join(" "))).to_string()
}

/// The flags of the shared crates for the parts which Go's vmauth doesn't link.
const UNUSED_FLAGS: [&str; 4] =
    ["denyQueryTracing", "insert.maxQueueDuration", "maxConcurrentInserts", "rpc.handshakeTimeout"];

/// The same for the metrics.
fn is_unused_metric(name: &str) -> bool {
    name.starts_with("vm_concurrent_insert_") || name.starts_with("vm_zstd_block_")
}

/// Runs vmauth until a signal stops it.
pub fn main() {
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

    // Go's vmauth links this cache too, so its metrics are exported.
    metricsql::register_regexp_cache_metrics();
    let gateway = Arc::new(Gateway::new(Options::from_flags()));
    if *flags::DRY_RUN.get() {
        check_config(&gateway);
        return;
    }

    let mut listen_addrs = flags::HTTP_LISTEN_ADDRS.get().0.clone();
    if listen_addrs.is_empty() {
        listen_addrs.push(":8427".to_owned());
    }
    let internal_addrs = flags::HTTP_INTERNAL_LISTEN_ADDR.get().0.clone();
    httpserver::check_health(&listen_addrs);
    infof!("starting esmauth at {}...", quote_list(&listen_addrs));
    let start = clock::monotonic_nanos();
    if flags::AUTH_CONFIG_PATH.get().is_empty() {
        fatalf!("missing required `-auth.config` command-line flag");
    }
    // Registered before the config is read, so it is read again if the signal arrives meanwhile.
    // See https://github.com/VictoriaMetrics/VictoriaMetrics/issues/1240
    let sighup = procutil::new_sighup_chan();
    if let Err(err) = gateway.reload_auth_config() {
        fatalf!("cannot load auth config: {:#}", err);
    }
    CONFIG_SUCCESS.set(1.0);
    CONFIG_TIMESTAMP.set(fasttime::unix_timestamp());
    let (stop, stopped) = crossbeam_channel::bounded::<()>(0);
    let reloader = std::thread::Builder::new().name("config-reload".to_owned()).spawn({
        let gateway = Arc::clone(&gateway);
        move || gateway.follow_auth_config(&sighup, &stopped)
    });
    let reloader = reloader.unwrap_or_else(|err| panicf!("FATAL: cannot spawn a thread: {err}"));

    start_servers(&gateway, &listen_addrs, &internal_addrs);
    infof!("started esmauth in {:.3} seconds", elapsed_secs(start));

    pushmetrics::init();
    let signal = procutil::wait_for_sigterm();
    // SIGINT; the only other one is SIGTERM.
    infof!("received signal {}", if signal == 2 { "interrupt" } else { "terminated" });
    pushmetrics::stop();

    let start = clock::monotonic_nanos();
    infof!("gracefully shutting down webservice at {}", quote_list(&listen_addrs));
    if let Err(err) = httpserver::stop(&listen_addrs) {
        fatalf!("cannot stop the webservice: {:#}", err);
    }
    infof!("successfully shut down the webservice in {:.3} seconds", elapsed_secs(start));
    drop(stop);
    let _ = reloader.join();
    infof!("successfully stopped esmauth in {:.3} seconds", elapsed_secs(start));
}

/// Starts the listeners. With separate addresses for it, the internal API isn't served to clients.
fn start_servers(gateway: &Arc<Gateway>, listen_addrs: &[String], internal_addrs: &[String]) {
    httpserver::set_heap_profiler(esm_alloc::heap_profile);
    // The handler of this path verifies -reloadAuthKey on its own.
    httpserver::register_auth_key_protected_paths(|r| r.path() == "/-/reload");
    let has_internal_addrs = !internal_addrs.is_empty();
    let handler = httpserver::handler({
        let gateway = Arc::clone(gateway);
        move |w, r| {
            if has_internal_addrs { gateway.handle(w, r) } else { gateway.handle_with_internal_routes(w, r) }
        }
    });
    let options = httpserver::ServeOptions {
        use_proxy_protocol: flags::USE_PROXY_PROTOCOL.get().clone(),
        disable_builtin_routes: has_internal_addrs,
    };
    httpserver::serve(listen_addrs, handler, options);
    if has_internal_addrs {
        let gateway = Arc::clone(gateway);
        let handler = httpserver::handler(move |w, r| gateway.handle_internal(w, r));
        httpserver::serve(internal_addrs, handler, httpserver::ServeOptions::default());
    }
}
