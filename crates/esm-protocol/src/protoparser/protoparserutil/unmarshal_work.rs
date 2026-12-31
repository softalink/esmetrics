use std::thread::JoinHandle;

use crossbeam_channel::{Sender, bounded};
use esm_runtime::{cgroup, panicf};
use parking_lot::RwLock;

use crate::pending::Pending;

type Work = Box<dyn FnOnce() + Send>;

struct Workers {
    tx: Sender<Work>,
    handles: Vec<JoinHandle<()>>,
}

static WORKERS: RwLock<Option<Workers>> = RwLock::new(None);

/// Runs `work` in the worker pool, or in the calling thread if the pool isn't started.
pub fn schedule_unmarshal_work(work: impl FnOnce() + Send + 'static) {
    let tx = WORKERS.read().as_ref().map(|w| w.tx.clone());
    match tx {
        Some(tx) => {
            let pending = Pending::new();
            let work = move || {
                work();
                drop(pending);
            };
            if let Err(e) = tx.send(Box::new(work)) {
                (e.into_inner())();
            }
        }
        None => work(),
    }
}

/// Starts the unmarshal workers.
pub fn start_unmarshal_workers() {
    let mut workers = WORKERS.write();
    if workers.is_some() {
        panicf!("BUG: it looks like startUnmarshalWorkers() has been already called without stopUnmarshalWorkers()");
    }
    let n = cgroup::available_cpus().max(1);
    let (tx, rx) = bounded::<Work>(n);
    let handles = (0..n)
        .map(|_| {
            let rx = rx.clone();
            std::thread::spawn(move || rx.iter().for_each(|work| work()))
        })
        .collect();
    *workers = Some(Workers { tx, handles });
}

/// Stops the unmarshal workers after they finish the scheduled work.
pub fn stop_unmarshal_workers() {
    let Some(Workers { tx, handles }) = WORKERS.write().take() else {
        return;
    };
    drop(tx);
    for h in handles {
        // A panic in a worker has already been reported by the panic hook.
        let _ = h.join();
    }
}
