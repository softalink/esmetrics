//! `metrics.Set`: a group of named metrics.
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use parking_lot::Mutex;

use super::summary::{DEFAULT_QUANTILES, DEFAULT_WINDOW};
use super::{Counter, FloatCounter, Gauge, Histogram, Summary};
use super::{add_tag, is_metadata_enabled, metric_family, validate_metric, write_metadata};
use crate::gofmt::format_g;

#[derive(Clone)]
enum Metric {
    Counter(Arc<Counter>),
    FloatCounter(Arc<FloatCounter>),
    Gauge(Arc<Gauge>),
    Histogram(Arc<Histogram>),
    Summary(Arc<Summary>),
    /// An auxiliary `{quantile="..."}` series of a summary.
    Quantile(Arc<Summary>, usize),
}

impl Metric {
    fn marshal_to(&self, name: &str, out: &mut String) {
        match self {
            Self::Counter(c) => c.marshal_to(name, out),
            Self::FloatCounter(c) => c.marshal_to(name, out),
            Self::Gauge(g) => g.marshal_to(name, out),
            Self::Histogram(h) => h.marshal_to(name, out),
            Self::Summary(s) => s.marshal_to(name, out),
            Self::Quantile(s, idx) => s.marshal_quantile(*idx, name, out),
        }
    }

    fn metric_type(&self) -> &'static str {
        match self {
            Self::Counter(_) | Self::FloatCounter(_) => "counter",
            Self::Gauge(_) => "gauge",
            // Prometheus histograms require `le` labels, so vmrange histograms are untyped.
            Self::Histogram(_) => "untyped",
            Self::Summary(_) | Self::Quantile(..) => "summary",
        }
    }
}

type Writer = Arc<dyn Fn(&mut String) + Send + Sync>;

#[derive(Default)]
struct Inner {
    metrics: BTreeMap<String, Metric>,
    writers: Vec<Writer>,
}

/// A set of metrics, exported with [`Set::write_prometheus`] or through [`register_set`](super::register_set).
#[derive(Default)]
pub struct Set(Mutex<Inner>);

/// Panics raised here must not log: logging itself counts messages in the default set.
fn check_name(name: &str) {
    if let Err(err) = validate_metric(name) {
        panic!("BUG: invalid metric name {name:?}: {err}");
    }
}

macro_rules! typed {
    ($new:ident, $get_or_create:ident, $variant:ident, $ty:ident) => {
        pub fn $new(&self, name: &str) -> Arc<$ty> {
            let m = Arc::new($ty::default());
            self.register(name, Metric::$variant(Arc::clone(&m)));
            m
        }

        pub fn $get_or_create(&self, name: &str) -> Arc<$ty> {
            match self.get_or_insert(name, || Metric::$variant(Arc::default())) {
                Metric::$variant(m) => m,
                _ => panic!("BUG: metric {name:?} isn't a {}", stringify!($ty)),
            }
        }
    };
}

impl Set {
    pub fn new() -> Self {
        Self::default()
    }

    typed!(new_counter, get_or_create_counter, Counter, Counter);
    typed!(new_float_counter, get_or_create_float_counter, FloatCounter, FloatCounter);
    typed!(new_histogram, get_or_create_histogram, Histogram, Histogram);

    /// Registers a gauge computed by `f` on every scrape.
    pub fn new_gauge(&self, name: &str, f: impl Fn() -> f64 + Send + Sync + 'static) -> Arc<Gauge> {
        let g = Arc::new(Gauge::with_callback(f));
        self.register(name, Metric::Gauge(Arc::clone(&g)));
        g
    }

    /// Registers a gauge changed via `set`, `inc`, `dec` and `add`.
    pub fn new_settable_gauge(&self, name: &str) -> Arc<Gauge> {
        let g = Arc::new(Gauge::default());
        self.register(name, Metric::Gauge(Arc::clone(&g)));
        g
    }

    pub fn get_or_create_gauge(&self, name: &str, f: impl Fn() -> f64 + Send + Sync + 'static) -> Arc<Gauge> {
        match self.get_or_insert(name, || Metric::Gauge(Arc::new(Gauge::with_callback(f)))) {
            Metric::Gauge(g) => g,
            _ => panic!("BUG: metric {name:?} isn't a Gauge"),
        }
    }

    /// Registers a gauge, replacing whatever was registered under `name`.
    pub(super) fn replace_gauge(&self, name: &str, g: Gauge) {
        self.0.lock().metrics.insert(name.to_owned(), Metric::Gauge(Arc::new(g)));
    }

    pub fn new_summary(&self, name: &str) -> Arc<Summary> {
        self.new_summary_ext(name, DEFAULT_WINDOW, &DEFAULT_QUANTILES)
    }

    pub fn new_summary_ext(&self, name: &str, window: Duration, quantiles: &[f64]) -> Arc<Summary> {
        check_name(name);
        let mut inner = self.0.lock();
        assert!(!inner.metrics.contains_key(name), "BUG: metric {name:?} is already registered");
        insert_summary(&mut inner, name, window, quantiles)
    }

    pub fn get_or_create_summary(&self, name: &str) -> Arc<Summary> {
        self.get_or_create_summary_ext(name, DEFAULT_WINDOW, &DEFAULT_QUANTILES)
    }

    pub fn get_or_create_summary_ext(&self, name: &str, window: Duration, quantiles: &[f64]) -> Arc<Summary> {
        let found = self.0.lock().metrics.get(name).cloned();
        let sm = match found {
            Some(Metric::Summary(sm)) => sm,
            Some(_) => panic!("BUG: metric {name:?} isn't a Summary"),
            None => {
                check_name(name);
                let mut inner = self.0.lock();
                match inner.metrics.get(name) {
                    Some(Metric::Summary(sm)) => Arc::clone(sm),
                    _ => insert_summary(&mut inner, name, window, quantiles),
                }
            }
        };
        assert!(sm.window == window, "BUG: invalid window requested for the summary {name:?}");
        assert!(sm.quantiles == quantiles, "BUG: invalid quantiles requested from the summary {name:?}");
        sm
    }

    fn register(&self, name: &str, m: Metric) {
        check_name(name);
        let mut inner = self.0.lock();
        assert!(!inner.metrics.contains_key(name), "BUG: metric {name:?} is already registered");
        inner.metrics.insert(name.to_owned(), m);
    }

    fn get_or_insert(&self, name: &str, create: impl FnOnce() -> Metric) -> Metric {
        if let Some(m) = self.0.lock().metrics.get(name) {
            return m.clone();
        }
        check_name(name);
        self.0.lock().metrics.entry(name.to_owned()).or_insert_with(create).clone()
    }

    /// Removes the metric. Returns false if it is missing or auxiliary.
    pub fn unregister_metric(&self, name: &str) -> bool {
        let mut inner = self.0.lock();
        let sm = match inner.metrics.get(name) {
            None | Some(Metric::Quantile(..)) => return false,
            Some(Metric::Summary(sm)) => Some(Arc::clone(sm)),
            Some(_) => None,
        };
        inner.metrics.remove(name);
        for q in sm.iter().flat_map(|sm| &sm.quantiles) {
            inner.metrics.remove(&quantile_name(name, *q));
        }
        true
    }

    /// Removes all the metrics and metrics writers.
    pub fn unregister_all_metrics(&self) {
        *self.0.lock() = Inner::default();
    }

    /// Sorted names of the registered metrics, without the auxiliary ones.
    pub fn list_metric_names(&self) -> Vec<String> {
        let inner = self.0.lock();
        inner.metrics.iter().filter(|(_, m)| !matches!(m, Metric::Quantile(..))).map(|(n, _)| n.clone()).collect()
    }

    /// `writer` must append complete lines in the Prometheus text format.
    pub fn register_metrics_writer(&self, writer: impl Fn(&mut String) + Send + Sync + 'static) {
        self.0.lock().writers.push(Arc::new(writer));
    }

    /// Appends all the metrics of the set in the Prometheus text format.
    pub fn write_prometheus(&self, out: &mut String) {
        // Gauge callbacks and writers run without the lock, since they may use the set.
        let (mut metrics, writers) = {
            let inner = self.0.lock();
            for m in inner.metrics.values() {
                if let Metric::Summary(sm) = m {
                    sm.update_quantiles();
                }
            }
            let metrics: Vec<(String, Metric)> = inner.metrics.iter().map(|(n, m)| (n.clone(), m.clone())).collect();
            (metrics, inner.writers.clone())
        };
        // Group by family, put quantiles before the sum and count of their summary, then order by name.
        metrics.sort_by(|(a, am), (b, bm)| {
            let key = |name, m| (metric_family(name), !matches!(m, &Metric::Quantile(..)), name);
            key(a.as_str(), am).cmp(&key(b.as_str(), bm))
        });
        let metadata = is_metadata_enabled();
        let mut prev_family = "";
        let mut buf = String::new();
        for (name, metric) in &metrics {
            if !metadata {
                metric.marshal_to(name, out);
                continue;
            }
            buf.clear();
            metric.marshal_to(name, &mut buf);
            if buf.is_empty() {
                continue;
            }
            let family = metric_family(name);
            if family != prev_family {
                write_metadata(out, family, metric.metric_type());
                prev_family = family;
            }
            out.push_str(&buf);
        }
        for writer in writers {
            writer(out);
        }
    }
}

fn quantile_name(name: &str, q: f64) -> String {
    add_tag(name, &format!("quantile=\"{}\"", format_g(q)))
}

fn insert_summary(inner: &mut Inner, name: &str, window: Duration, quantiles: &[f64]) -> Arc<Summary> {
    let sm = Summary::register(window, quantiles);
    inner.metrics.insert(name.to_owned(), Metric::Summary(Arc::clone(&sm)));
    for (i, q) in quantiles.iter().enumerate() {
        let qname = quantile_name(name, *q);
        assert!(!inner.metrics.contains_key(&qname), "BUG: metric {qname:?} is already registered");
        inner.metrics.insert(qname, Metric::Quantile(Arc::clone(&sm), i));
    }
    sm
}
