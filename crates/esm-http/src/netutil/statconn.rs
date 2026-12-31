use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use esm_runtime::clock;
use esm_runtime::metrics::{self, Counter, Set};
use esm_runtime::os::RawFd;
use parking_lot::Mutex;

use super::Stream;
use super::connslots::ConnSlots;

/// A gauge of open connections, shared by everything using the same metric name.
pub(crate) fn conns_gauge(name: String) -> Arc<AtomicI64> {
    static GAUGES: LazyLock<Mutex<HashMap<String, Arc<AtomicI64>>>> = LazyLock::new(Default::default);
    let mut gauges = GAUGES.lock();
    Arc::clone(gauges.entry(name).or_insert_with_key(|name| {
        let n = Arc::new(AtomicI64::new(0));
        let n2 = Arc::clone(&n);
        metrics::register_gauge(name, move || n2.load(Ordering::Relaxed) as f64);
        n
    }))
}

/// Counters of the connections accepted by one listener.
#[derive(Clone)]
pub struct ConnMetrics {
    read_calls: Arc<Counter>,
    read_bytes: Arc<Counter>,
    read_errors: Arc<Counter>,
    read_timeouts: Arc<Counter>,
    write_calls: Arc<Counter>,
    written_bytes: Arc<Counter>,
    write_errors: Arc<Counter>,
    write_timeouts: Arc<Counter>,
    conns: Arc<AtomicI64>,
}

impl ConnMetrics {
    pub fn new(group: &str, name: &str, addr: &str) -> Self {
        Self::with_counters(group, name, addr, metrics::get_or_create_counter, conns_gauge)
    }

    /// Registers the metrics at `set`, which must not have them yet.
    pub(super) fn new_in(set: &Set, group: &str, name: &str, addr: &str) -> Self {
        let conns = |name: String| {
            let n = Arc::new(AtomicI64::new(0));
            let shown = Arc::clone(&n);
            set.new_gauge(&name, move || shown.load(Ordering::Relaxed) as f64);
            n
        };
        Self::with_counters(group, name, addr, |name| set.new_counter(name), conns)
    }

    fn with_counters(
        group: &str,
        name: &str,
        addr: &str,
        counter: impl Fn(&str) -> Arc<Counter>,
        conns: impl Fn(String) -> Arc<AtomicI64>,
    ) -> Self {
        let labels = format!("name={name:?}, addr={addr:?}");
        let c = |metric: &str, extra: &str| counter(&format!("{group}_{metric}{{{labels}{extra}}}"));
        c("errors_total", ", type=\"close\"");
        Self {
            read_calls: c("read_calls_total", ""),
            read_bytes: c("read_bytes_total", ""),
            read_errors: c("errors_total", ", type=\"read\""),
            read_timeouts: c("read_timeouts_total", ""),
            write_calls: c("write_calls_total", ""),
            written_bytes: c("written_bytes_total", ""),
            write_errors: c("errors_total", ", type=\"write\""),
            write_timeouts: c("write_timeouts_total", ""),
            conns: conns(format!("{group}_conns{{{labels}}}")),
        }
    }
}

fn is_timeout(e: &io::Error) -> bool {
    matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut)
}

/// An open connection counted by [`ConnMetrics`].
pub(crate) struct ConnStats {
    cm: ConnMetrics,
    /// The place of an accepted connection. It must be released after closing the connection.
    _slots: Option<ConnSlots>,
}

impl ConnStats {
    pub(super) fn new(cm: &ConnMetrics, slots: Option<ConnSlots>) -> Self {
        cm.conns.fetch_add(1, Ordering::Relaxed);
        Self { cm: cm.clone(), _slots: slots }
    }

    pub(crate) fn count_read(&self, read: impl FnOnce() -> io::Result<usize>) -> io::Result<usize> {
        let start = clock::now_secs();
        let result = read();
        self.cm.read_calls.inc();
        match &result {
            Ok(n) => self.cm.read_bytes.add(*n as u64),
            Err(e) if is_timeout(e) => {
                if clock::now_secs() - start > 1 {
                    self.cm.read_timeouts.inc();
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => self.cm.read_errors.inc(),
        }
        result
    }

    pub(crate) fn count_write(&self, write: impl FnOnce() -> io::Result<usize>) -> io::Result<usize> {
        let result = write();
        self.cm.write_calls.inc();
        match &result {
            Ok(n) => self.cm.written_bytes.add(*n as u64),
            Err(e) if is_timeout(e) => self.cm.write_timeouts.inc(),
            Err(_) => self.cm.write_errors.inc(),
        }
        result
    }
}

impl Drop for ConnStats {
    fn drop(&mut self) {
        self.cm.conns.fetch_sub(1, Ordering::Relaxed);
    }
}

/// A stream updating [`ConnMetrics`].
pub struct StatStream<S> {
    inner: S,
    /// Dropped after closing the connection.
    stats: ConnStats,
}

impl<S: Stream> StatStream<S> {
    pub(super) fn new(inner: S, cm: &ConnMetrics, slots: ConnSlots) -> Self {
        Self { inner, stats: ConnStats::new(cm, Some(slots)) }
    }

    pub(super) fn into_parts(self) -> (S, ConnStats) {
        (self.inner, self.stats)
    }
}

impl<S: Stream> Read for StatStream<S> {
    #[inline]
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.stats.count_read(|| self.inner.read(buf))
    }
}

impl<S: Stream> Write for StatStream<S> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.stats.count_write(|| self.inner.write(buf))
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

impl<S: Stream> Stream for StatStream<S> {
    fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        self.inner.set_read_timeout(timeout)
    }
    fn set_write_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        self.inner.set_write_timeout(timeout)
    }
    fn raw_fd(&self) -> RawFd {
        self.inner.raw_fd()
    }
}
