use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::os::fd::RawFd;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use parking_lot::Mutex;
use vm_runtime::clock;
use vm_runtime::metrics::{self, Counter};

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
        let labels = format!("name={name:?}, addr={addr:?}");
        let c =
            |metric: &str, extra: &str| metrics::get_or_create_counter(&format!("{group}_{metric}{{{labels}{extra}}}"));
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
            conns: conns_gauge(format!("{group}_conns{{{labels}}}")),
        }
    }
}

fn is_timeout(e: &io::Error) -> bool {
    matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut)
}

/// A stream updating [`ConnMetrics`].
pub struct StatStream<S> {
    inner: S,
    cm: ConnMetrics,
    /// Released after closing the connection.
    _slots: ConnSlots,
}

impl<S: Stream> StatStream<S> {
    pub(super) fn new(inner: S, cm: &ConnMetrics, slots: ConnSlots) -> Self {
        cm.conns.fetch_add(1, Ordering::Relaxed);
        Self { inner, cm: cm.clone(), _slots: slots }
    }
}

impl<S> Drop for StatStream<S> {
    fn drop(&mut self) {
        self.cm.conns.fetch_sub(1, Ordering::Relaxed);
    }
}

impl<S: Stream> Read for StatStream<S> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let start = clock::now_secs();
        let result = self.inner.read(buf);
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
}

impl<S: Stream> Write for StatStream<S> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let result = self.inner.write(buf);
        self.cm.write_calls.inc();
        match &result {
            Ok(n) => self.cm.written_bytes.add(*n as u64),
            Err(e) if is_timeout(e) => self.cm.write_timeouts.inc(),
            Err(_) => self.cm.write_errors.inc(),
        }
        result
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
