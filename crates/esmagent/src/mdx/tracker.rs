//! The instances of VictoriaMetrics services.
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use crossbeam_channel::{RecvTimeoutError, Sender};
use esm_runtime::fatalf;
use esm_util::fasttime;
use parking_lot::RwLock;

const ENTRY_TTL_SECS: u64 = 3600;
const CLEANUP_INTERVAL: Duration = Duration::from_secs(60);

/// The time of the last access by the key of the instance.
type Entries = RwLock<HashMap<Box<[u8]>, AtomicU64>>;

pub(super) struct InstanceTracker {
    entries: Arc<Entries>,
    /// Dropping the sender stops the thread.
    cleaner: Option<(Sender<()>, JoinHandle<()>)>,
}

fn clean_stale(entries: &Entries) {
    let now = fasttime::unix_timestamp();
    let is_stale = |last_access: u64| now > last_access + ENTRY_TTL_SECS;
    if entries.read().values().any(|t| is_stale(t.load(Ordering::Relaxed))) {
        entries.write().retain(|_, t| !is_stale(*t.get_mut()));
    }
}

impl InstanceTracker {
    pub fn new() -> Self {
        Self::with_cleanup_interval(CLEANUP_INTERVAL)
    }

    fn with_cleanup_interval(interval: Duration) -> Self {
        let entries = Arc::new(Entries::default());
        let (stop, stopped) = crossbeam_channel::bounded::<()>(0);
        let cleaned = Arc::clone(&entries);
        let cleaner = std::thread::Builder::new().name("mdx-cleaner".to_owned()).spawn(move || {
            while stopped.recv_timeout(interval) == Err(RecvTimeoutError::Timeout) {
                clean_stale(&cleaned);
            }
        });
        let cleaner = cleaner.unwrap_or_else(|e| fatalf!("cannot start the cleaner of mdx instances: {}", e));
        Self { entries, cleaner: Some((stop, cleaner)) }
    }

    pub fn len(&self) -> usize {
        self.entries.read().len()
    }

    /// Updates the last access time of the instance. Returns false if it isn't tracked.
    pub fn touch(&self, key: &[u8]) -> bool {
        let entries = self.entries.read();
        let Some(last_access) = entries.get(key) else { return false };
        last_access.store(fasttime::unix_timestamp(), Ordering::Relaxed);
        true
    }

    pub fn register(&self, key: &[u8]) {
        self.entries.write().insert(key.into(), AtomicU64::new(fasttime::unix_timestamp()));
    }

    pub fn clean_stale(&self) {
        clean_stale(&self.entries);
    }
}

impl Drop for InstanceTracker {
    fn drop(&mut self) {
        if let Some((stop, cleaner)) = self.cleaner.take() {
            drop(stop);
            let _ = cleaner.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_thread_removes_stale_entries() {
        let tracker = InstanceTracker::with_cleanup_interval(Duration::from_millis(1));
        tracker.register(b"fresh");
        tracker.entries.write().insert(b"stale"[..].into(), AtomicU64::new(0));
        esm_testutil::with_go_timeout(Duration::from_secs(1), || {
            while tracker.len() > 1 {
                std::thread::yield_now();
            }
        });
        assert!(tracker.touch(b"fresh"));
    }
}
