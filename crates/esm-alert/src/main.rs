//! The binary `esmalert`.
use esm_runtime::{buildinfo, flagutil, metrics, procutil};

/// The version reported unless `VM_BUILD_VERSION` is set at build time. It names the VictoriaMetrics release
/// this port follows.
const DEFAULT_VERSION: &str = concat!("vmalert-esmetrics-", env!("CARGO_PKG_VERSION"), "-tags-v1.159.0-12-gdc941f10");

fn main() {
    // This must be done before opening any files or connections. A failure only lowers the possible concurrency.
    let _ = procutil::raise_open_files_limit();
    buildinfo::set_version(option_env!("VM_BUILD_VERSION").unwrap_or(DEFAULT_VERSION));
    flagutil::exclude_flags(esm_alert::is_foreign_flag);
    metrics::exclude_metrics(esm_alert::is_foreign_metric);
    esm_http::httpserver::set_heap_profiler(esm_alloc::heap_profile);
    esm_alert::esmalert::run();
}
