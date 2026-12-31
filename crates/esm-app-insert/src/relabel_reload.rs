//! `Init` of `app/vminsert/relabel`.
use anyhow::Result;
use esm_runtime::gofmt::Quoted;
use esm_runtime::{fatalf, infof, procutil};

use crate::relabel::{RELABEL_CONFIG, ReloadMetrics, load_config, must_load_config, shown_path};

/// Checks the config at `-relabelConfig`.
pub fn check_relabel_config() -> Result<()> {
    load_config().map(drop)
}

/// Loads `-relabelConfig` and reloads it on SIGHUP.
pub(crate) fn init() {
    // Registered before the first load, so a signal arriving during it isn't lost.
    let sighup = procutil::new_sighup_chan();
    let pcs = must_load_config();
    if RELABEL_CONFIG.get().is_empty() {
        return;
    }
    let metrics = ReloadMetrics::register();
    metrics.apply(pcs);

    let reloader = std::thread::Builder::new().name("relabel-reload".to_owned()).spawn(move || {
        let shown = shown_path();
        for _ in sighup {
            metrics.reloads.inc();
            infof!("received SIGHUP; reloading -relabelConfig={}...", Quoted(&shown));
            match load_config() {
                Ok(pcs) => {
                    metrics.apply(pcs);
                    infof!("successfully reloaded -relabelConfig={}", Quoted(&shown));
                }
                Err(e) => metrics.failed(&e),
            }
        }
    });
    if let Err(e) = reloader {
        fatalf!("cannot start the reloader of -relabelConfig: {}", e);
    }
}
