//! A background thread running periodic tasks until it is dropped.
use std::thread::JoinHandle;
use std::time::Duration;

use crossbeam_channel::{RecvTimeoutError, Sender};
use esm_runtime::clock;

/// Bounds the real time wait, so clock changes are noticed.
const MAX_WAIT: Duration = Duration::from_secs(2);

pub(crate) struct Periodic {
    worker: Option<(Sender<()>, JoinHandle<()>)>,
}

impl Periodic {
    /// Calls `task(i)` every `periods[i]` of [`clock`] time.
    pub(crate) fn spawn<const N: usize>(periods: [Duration; N], mut task: impl FnMut(usize) + Send + 'static) -> Self {
        let (stop, stopped) = crossbeam_channel::bounded::<()>(0);
        let periods = periods.map(|p| i64::try_from(p.as_nanos()).unwrap_or(i64::MAX));
        let mut next = periods.map(|p| clock::now_nanos().saturating_add(p));
        let handle = std::thread::spawn(move || {
            while let Some((i, &deadline)) = next.iter().enumerate().min_by_key(|(_, t)| **t) {
                let wait = u64::try_from(deadline.saturating_sub(clock::now_nanos())).unwrap_or(0);
                if stopped.recv_timeout(Duration::from_nanos(wait).min(MAX_WAIT)) != Err(RecvTimeoutError::Timeout) {
                    return;
                }
                let now = clock::now_nanos();
                if now >= deadline {
                    task(i);
                    next[i] = clock::now_nanos().saturating_add(periods[i]);
                } else if deadline - now > periods[i] {
                    // The clock was stepped back.
                    next[i] = now + periods[i];
                }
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
                esm_runtime::errorf!("BUG: a cache cleaner panicked");
            }
        }
    }
}
