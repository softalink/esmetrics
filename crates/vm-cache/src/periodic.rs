//! A background thread running periodic tasks until it is dropped.
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crossbeam_channel::{RecvTimeoutError, Sender};

pub(crate) struct Periodic {
    worker: Option<(Sender<()>, JoinHandle<()>)>,
}

impl Periodic {
    /// Calls `task(i)` every `periods[i]`.
    pub(crate) fn spawn<const N: usize>(periods: [Duration; N], mut task: impl FnMut(usize) + Send + 'static) -> Self {
        let (stop, stopped) = crossbeam_channel::bounded::<()>(0);
        let handle = std::thread::spawn(move || {
            let mut next = periods.map(|p| Instant::now() + p);
            while let Some((i, &deadline)) = next.iter().enumerate().min_by_key(|(_, t)| **t) {
                let wait = deadline.saturating_duration_since(Instant::now());
                if stopped.recv_timeout(wait) != Err(RecvTimeoutError::Timeout) {
                    return;
                }
                task(i);
                next[i] = Instant::now() + periods[i];
            }
        });
        Self { worker: Some((stop, handle)) }
    }
}

impl Drop for Periodic {
    fn drop(&mut self) {
        if let Some((stop, handle)) = self.worker.take() {
            drop(stop);
            if handle.join().is_err() {
                vm_runtime::errorf!("BUG: a cache cleaner panicked");
            }
        }
    }
}
