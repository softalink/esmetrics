//! `main.go`: starting and stopping the node.
use std::collections::HashSet;

use esm_http::{httpserver, pushmetrics};
use esm_protocol::protoparser::opentelemetry::stream::init_decode_options;
use esm_protocol::protoparser::protoparserutil::{start_unmarshal_workers, stop_unmarshal_workers};
use esm_rpc::esinsertapi;
use esm_runtime::gofmt::Quoted;
use esm_runtime::{buildinfo, clock, envflag, fatalf, infof, logger, procutil, warnf};
use esm_storage::timeserieslimits;

use crate::flags::*;
use crate::servers::{self, Stopper};
use crate::{clusternative, netstorage, relabel_reload, routes};

const USAGE: &str = "
esinsert accepts data via popular data ingestion protocols and routes it to esstorage nodes configured via -storageNode.

See the docs at https://docs.victoriametrics.com/victoriametrics/cluster-victoriametrics/ .
";

/// The version reported unless `VM_BUILD_VERSION` is set at build time. It names the
/// VictoriaMetrics release this port follows, since clients parse the `vX.Y.Z` part.
const DEFAULT_VERSION: &str =
    concat!("vminsert-esmetrics-", env!("CARGO_PKG_VERSION"), "-tags-v1.159.0-12-gdc941f10-cluster");

/// The seed for the second level of `vminsert` nodes in a multi-level cluster. Otherwise it would distribute time series unevenly.
/// See <https://github.com/VictoriaMetrics/VictoriaMetrics/issues/1672>
const CLUSTERNATIVE_HASH_SEED: u64 = 0xabcd_ef01_2345_6789;

fn elapsed_secs(start: i64) -> f64 {
    (clock::monotonic_nanos() - start) as f64 / 1e9
}

/// Formats a list as Go does with `%s`.
fn list_string(items: &[String]) -> String {
    format!("[{}]", items.join(" "))
}

fn find_duplicate(items: &[String]) -> Option<&String> {
    let mut visited = HashSet::new();
    items.iter().find(|item| !visited.insert(*item))
}

fn check_storage_nodes(addrs: &[String]) {
    if addrs.is_empty() {
        fatalf!("missing -storageNode arg");
    }
    if addrs.iter().any(String::is_empty) {
        fatalf!(
            "found empty address of storage node in the -storageNodes flag, please make sure that all -storageNode args are non-empty"
        );
    }
    if let Some(addr) = find_duplicate(addrs) {
        fatalf!("found equal addresses of storage nodes in the -storageNodes flag: {}", Quoted(addr));
    }
}

/// Everything below the HTTP server.
pub struct Layers {
    clusternative_server: Option<esinsertapi::Server>,
    servers: Vec<Stopper>,
}

impl Layers {
    /// Connects to the storage nodes and starts the servers for data, as configured by the flags.
    pub fn start() -> Self {
        let addrs = STORAGE_NODES.get().to_vec();
        infof!("initializing netstorage for storageNodes {}...", list_string(&addrs));
        let start = clock::monotonic_nanos();
        check_storage_nodes(&addrs);
        let clusternative_addr = CLUSTERNATIVE_LISTEN_ADDR.get();
        netstorage::init(&addrs, if clusternative_addr.is_empty() { 0 } else { CLUSTERNATIVE_HASH_SEED });
        infof!("successfully initialized netstorage in {:.3} seconds", elapsed_secs(start));

        relabel_reload::init();
        let max_labels = usize::try_from(*MAX_LABELS_PER_TIMESERIES.get()).unwrap_or(0);
        timeserieslimits::must_init(max_labels, *MAX_LABEL_NAME_LEN.get(), *MAX_LABEL_VALUE_LEN.get());
        init_decode_options();
        start_unmarshal_workers();
        let clusternative_server = (!clusternative_addr.is_empty()).then(|| {
            clusternative::new_vminsert_server(clusternative_addr)
                .unwrap_or_else(|e| fatalf!("cannot initialize vminsertapi server: {:#}", e))
        });
        // The tenants of the data are given by its labels.
        Self { clusternative_server, servers: servers::start(None) }
    }

    /// Stops the servers and sends the buffered data. The HTTP server must be stopped before.
    pub fn stop(self) {
        if let Some(server) = self.clusternative_server {
            server.must_stop();
        }
        for stop in self.servers {
            stop();
        }
        stop_unmarshal_workers();

        infof!("shutting down neststorage...");
        let start = clock::monotonic_nanos();
        netstorage::must_stop();
        infof!("successfully stopped netstorage in {:.3} seconds", elapsed_secs(start));

        relabel_reload::stop();
    }
}

/// Runs the node until it gets a signal to stop.
pub fn run() {
    // This must be done before opening any files or connections.
    let open_files_limit = procutil::raise_open_files_limit();
    buildinfo::set_version(option_env!("VM_BUILD_VERSION").unwrap_or(DEFAULT_VERSION));
    envflag::parse(USAGE);
    pushmetrics::init_secret_flags();
    buildinfo::init();
    logger::init();
    if let Err(e) = open_files_limit {
        warnf!("cannot raise the limit on the number of open files: {}", e);
    }

    let listen_addrs = match HTTP_LISTEN_ADDRS.get().to_vec() {
        addrs if addrs.is_empty() => vec![":8480".to_owned()],
        addrs => addrs,
    };
    httpserver::check_health(&listen_addrs);
    metricsql::register_regexp_cache_metrics();
    let layers = Layers::start();

    httpserver::serve(
        &listen_addrs,
        httpserver::handler(routes::request_handler),
        httpserver::ServeOptions { use_proxy_protocol: USE_PROXY_PROTOCOL.get().clone(), ..Default::default() },
    );

    pushmetrics::init();
    let signal = procutil::wait_for_sigterm();
    // SIGINT; the only other one is SIGTERM.
    infof!("service received signal {}", if signal == 2 { "interrupt" } else { "terminated" });
    pushmetrics::stop();

    infof!("gracefully shutting down http service at {}", Quoted(&list_string(&listen_addrs)));
    let start = clock::monotonic_nanos();
    if let Err(e) = httpserver::stop(&listen_addrs) {
        fatalf!("cannot stop http service: {:#}", e);
    }
    infof!("successfully shut down http service in {:.3} seconds", elapsed_secs(start));

    layers.stop();
    infof!("the esinsert has been stopped");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_duplicates() {
        let f = |items: &[&str]| find_duplicate(&items.iter().map(ToString::to_string).collect::<Vec<_>>()).cloned();
        assert_eq!(f(&[]), None);
        assert_eq!(f(&["a", "b", "ab"]), None);
        assert_eq!(f(&["a", "b", "c", "b", "a"]), Some("b".to_owned()));
    }
}
