//! Prometheus-compatible process metrics (github.com/VictoriaMetrics/metrics).
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock};

use parking_lot::Mutex;

/// Monotonic (by convention) integer counter.
#[derive(Default)]
pub struct Counter(AtomicU64);

impl Counter {
    pub fn inc(&self) {
        self.add(1);
    }
    pub fn add(&self, n: u64) {
        self.0.fetch_add(n, Ordering::Relaxed);
    }
    pub fn dec(&self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
    pub fn set(&self, n: u64) {
        self.0.store(n, Ordering::Relaxed);
    }
    pub fn get(&self) -> u64 {
        self.0.load(Ordering::Relaxed)
    }
}

type GaugeFn = Box<dyn Fn() -> f64 + Send + Sync>;

enum Metric {
    Counter(Arc<Counter>),
    Gauge(GaugeFn),
}

static REGISTRY: LazyLock<Mutex<BTreeMap<String, Metric>>> = LazyLock::new(Default::default);

/// Returns the counter registered under `name` (which may contain labels), creating it if needed.
pub fn get_or_create_counter(name: &str) -> Arc<Counter> {
    let mut registry = REGISTRY.lock();
    let metric = registry.entry(name.to_owned()).or_insert_with(|| Metric::Counter(Arc::default()));
    match metric {
        Metric::Counter(c) => Arc::clone(c),
        Metric::Gauge(_) => crate::panicf!("BUG: metric {name:?} isn't a counter"),
    }
}

/// Registers a gauge whose value is computed on every scrape.
pub fn register_gauge(name: &str, f: impl Fn() -> f64 + Send + Sync + 'static) {
    REGISTRY.lock().insert(name.to_owned(), Metric::Gauge(Box::new(f)));
}

/// Appends all the registered metrics in Prometheus text format.
pub fn write_prometheus(out: &mut String) {
    use std::fmt::Write;
    for (name, metric) in REGISTRY.lock().iter() {
        // Writing to a String cannot fail.
        let _ = match metric {
            Metric::Counter(c) => writeln!(out, "{name} {}", c.get()),
            Metric::Gauge(f) => writeln!(out, "{name} {}", f()),
        };
    }
}

/// Declares a lazily registered static counter: `counter!(pub ROWS, "vm_rows_total");`
#[macro_export]
macro_rules! counter {
    ($vis:vis $ident:ident, $name:expr) => {
        $vis static $ident: std::sync::LazyLock<std::sync::Arc<$crate::metrics::Counter>> =
            std::sync::LazyLock::new(|| $crate::metrics::get_or_create_counter($name));
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_counters_and_gauges() {
        counter!(HITS, r#"test_hits_total{path="/x"}"#);
        HITS.add(3);
        register_gauge("test_gauge", || 1.5);
        let mut out = String::new();
        write_prometheus(&mut out);
        assert!(out.contains("test_hits_total{path=\"/x\"} 3\n") && out.contains("test_gauge 1.5\n"), "{out}");
    }
}
