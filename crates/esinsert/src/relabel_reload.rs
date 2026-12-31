//! `Init` and `Stop` of `app/vminsert/relabel`.
use std::thread::JoinHandle;
use std::time::Duration;

use crossbeam_channel::{Receiver, Sender, never, tick};
use esm_runtime::gofmt::Quoted;
use esm_runtime::{fatalf, infof, procutil};
use parking_lot::Mutex;

use crate::flags::RELABEL_CONFIG_CHECK_INTERVAL;
use crate::relabel::{RELABEL_CONFIG, ReloadMetrics, load_config, must_load_config, shown_path};

/// The thread which reloads the config. It stops when the sender is dropped.
static RELOADER: Mutex<Option<(Sender<()>, JoinHandle<()>)>> = Mutex::new(None);

/// Loads `-relabelConfig` and reloads it on SIGHUP and every `-relabelConfigCheckInterval`.
pub(crate) fn init() {
    // Registered before the first load, so a signal arriving during it isn't lost.
    let sighup = procutil::new_sighup_chan();
    let pcs = must_load_config();
    if RELABEL_CONFIG.get().is_empty() {
        return;
    }
    let metrics = ReloadMetrics::register();
    let mut current = pcs.as_ref().map(ToString::to_string);
    metrics.apply(pcs);

    let (stop_tx, stop) = crossbeam_channel::bounded(0);
    let interval = *RELABEL_CONFIG_CHECK_INTERVAL.get();
    let reloader = std::thread::Builder::new().name("relabel-reload".to_owned()).spawn(move || {
        let shown = shown_path();
        while let Some(is_signal) = wait_for_check(&sighup, interval, &stop) {
            if is_signal {
                metrics.reloads.inc();
                infof!("received SIGHUP; reloading -relabelConfig={}...", Quoted(&shown));
            }
            let pcs = match load_config() {
                Ok(pcs) => pcs,
                Err(e) => {
                    metrics.failed(&e);
                    continue;
                }
            };
            let new = pcs.as_ref().map(ToString::to_string);
            if new == current {
                // The previous reload could have been unsuccessful. The timestamp remains, since the version of the config is the same.
                metrics.set_success();
                // Periodic checks aren't logged.
                if is_signal {
                    infof!("nothing changed in {}", Quoted(&shown));
                }
                continue;
            }
            current = new;
            metrics.apply(pcs);
            infof!("successfully reloaded -relabelConfig={}", Quoted(&shown));
        }
        infof!("stopping relabel config reloader");
    });
    match reloader {
        Ok(thread) => *RELOADER.lock() = Some((stop_tx, thread)),
        Err(e) => fatalf!("cannot start the reloader of -relabelConfig: {}", e),
    }
}

/// Waits until the config must be checked. Returns whether this is due to a signal, or `None` on the stop.
fn wait_for_check(sighup: &Receiver<i32>, interval: Duration, stop: &Receiver<()>) -> Option<bool> {
    let ticker = if interval.is_zero() { never() } else { tick(interval) };
    crossbeam_channel::select! {
        recv(sighup) -> signal => signal.is_ok().then_some(true),
        recv(ticker) -> _ => Some(false),
        recv(stop) -> _ => None,
    }
}

/// Stops the reloader.
pub(crate) fn stop() {
    if let Some((stop, thread)) = RELOADER.lock().take() {
        drop(stop);
        // A panic in the thread has already been reported by the panic hook.
        let _ = thread.join();
    }
}
