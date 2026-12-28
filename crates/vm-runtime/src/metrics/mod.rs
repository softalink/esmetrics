//! Prometheus-compatible process metrics (github.com/VictoriaMetrics/metrics).
use std::fmt::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Once};

use parking_lot::Mutex;

mod fast;
mod histogram;
mod process;
mod scalar;
mod set;
mod summary;
mod validator;

pub use fast::Fast;
pub use histogram::Histogram;
pub use process::{init_process_metrics, write_fd_metrics, write_process_metrics};
pub use scalar::{Counter, FloatCounter, Gauge};
pub use set::Set;
pub use summary::Summary;
pub use validator::validate_metric;

/// Registers package-level metrics before the first scrape, so they are exported while still zero.
/// Submit with `inventory::submit! { metrics::Init(|| { ... }) }`.
pub struct Init(pub fn());
inventory::collect!(Init);

static DEFAULT_SET: LazyLock<Arc<Set>> = LazyLock::new(Default::default);
static SETS: Mutex<Vec<Arc<Set>>> = Mutex::new(Vec::new());
static EXPOSE_METADATA: AtomicBool = AtomicBool::new(false);

/// The set used by the free functions of this module.
pub fn default_set() -> &'static Arc<Set> {
    &DEFAULT_SET
}

/// Includes `set` into the output of [`write_prometheus`].
pub fn register_set(set: &Arc<Set>) {
    let mut sets = SETS.lock();
    if !sets.iter().any(|s| Arc::ptr_eq(s, set)) {
        sets.push(Arc::clone(set));
    }
}

/// Stops exporting `set`; `destroy` also drops all its metrics.
pub fn unregister_set(set: &Arc<Set>, destroy: bool) {
    SETS.lock().retain(|s| !Arc::ptr_eq(s, set));
    if destroy {
        set.unregister_all_metrics();
    }
}

macro_rules! global {
    ($($(#[$meta:meta])* $name:ident -> $ty:ty;)*) => { $(
        $(#[$meta])*
        pub fn $name(name: &str) -> Arc<$ty> {
            DEFAULT_SET.$name(name)
        }
    )* };
}
global! {
    new_counter -> Counter;
    /// Returns the counter registered under `name` (which may contain labels), creating it if needed.
    get_or_create_counter -> Counter;
    new_float_counter -> FloatCounter;
    get_or_create_float_counter -> FloatCounter;
    new_histogram -> Histogram;
    get_or_create_histogram -> Histogram;
    new_summary -> Summary;
    get_or_create_summary -> Summary;
}

pub fn new_summary_ext(name: &str, window: std::time::Duration, quantiles: &[f64]) -> Arc<Summary> {
    DEFAULT_SET.new_summary_ext(name, window, quantiles)
}

pub fn get_or_create_summary_ext(name: &str, window: std::time::Duration, quantiles: &[f64]) -> Arc<Summary> {
    DEFAULT_SET.get_or_create_summary_ext(name, window, quantiles)
}

pub fn new_gauge(name: &str, f: impl Fn() -> f64 + Send + Sync + 'static) -> Arc<Gauge> {
    DEFAULT_SET.new_gauge(name, f)
}

pub fn get_or_create_gauge(name: &str, f: impl Fn() -> f64 + Send + Sync + 'static) -> Arc<Gauge> {
    DEFAULT_SET.get_or_create_gauge(name, f)
}

/// Registers a gauge whose value is computed on every scrape, replacing any previous one.
pub fn register_gauge(name: &str, f: impl Fn() -> f64 + Send + Sync + 'static) {
    DEFAULT_SET.replace_gauge(name, Gauge::with_callback(f));
}

pub fn unregister_metric(name: &str) -> bool {
    DEFAULT_SET.unregister_metric(name)
}

/// Tells by the name of a time series, including its labels, whether to leave it out.
pub type IsExcluded = fn(&str) -> bool;

static EXCLUDED: Mutex<Option<IsExcluded>> = Mutex::new(None);

/// Leaves the time series of the default set for which `is_excluded` returns true out of [`write_prometheus`]. The metadata
/// is left out if no other series of the metric is written. See [`exclude_flags`](crate::flagutil::exclude_flags).
pub fn exclude_metrics(is_excluded: IsExcluded) {
    *EXCLUDED.lock() = Some(is_excluded);
}

/// Appends `metrics` without the excluded time series.
fn write_without_excluded(out: &mut String, metrics: &str, is_excluded: IsExcluded) {
    // The metadata of the current metric until a series of it is written.
    let mut metadata = String::new();
    let mut has_excluded = false;
    for line in metrics.split_inclusive('\n') {
        if line.starts_with("# HELP ") {
            if !has_excluded {
                out.push_str(&metadata);
            }
            metadata.clear();
            has_excluded = false;
        }
        if line.starts_with('#') {
            metadata.push_str(line);
        } else if is_excluded(line.rsplit_once(' ').map_or(line, |(series, _)| series)) {
            has_excluded = true;
        } else {
            out.push_str(&metadata);
            metadata.clear();
            out.push_str(line);
        }
    }
    if !has_excluded {
        out.push_str(&metadata);
    }
}

/// Appends the metrics of the default set and of all the registered sets in Prometheus text format.
pub fn write_prometheus(out: &mut String) {
    static INIT: Once = Once::new();
    INIT.call_once(|| inventory::iter::<Init>.into_iter().for_each(|i| (i.0)()));
    let excluded = *EXCLUDED.lock();
    match excluded {
        None => DEFAULT_SET.write_prometheus(out),
        Some(is_excluded) => {
            let mut all = String::new();
            DEFAULT_SET.write_prometheus(&mut all);
            write_without_excluded(out, &all, is_excluded);
        }
    }
    let sets = SETS.lock().clone();
    for set in sets {
        set.write_prometheus(out);
    }
}

/// Enables `# HELP` and `# TYPE` lines in the output.
pub fn expose_metadata(v: bool) {
    EXPOSE_METADATA.store(v, Ordering::Relaxed);
}

fn is_metadata_enabled() -> bool {
    EXPOSE_METADATA.load(Ordering::Relaxed)
}

fn write_metadata(out: &mut String, family: &str, metric_type: &str) {
    // Writing to a String cannot fail.
    let _ = writeln!(out, "# HELP {family}\n# TYPE {family} {metric_type}");
}

/// Writes `HELP` and `TYPE` lines for `name` if [`expose_metadata`] is enabled.
pub fn write_metadata_if_needed(out: &mut String, name: &str, metric_type: &str) {
    if is_metadata_enabled() {
        write_metadata(out, metric_family(name), metric_type);
    }
}

pub fn write_gauge_u64(out: &mut String, name: &str, value: u64) {
    write_metadata_if_needed(out, name, "gauge");
    let _ = writeln!(out, "{name} {value}");
}

pub fn write_gauge_f64(out: &mut String, name: &str, value: f64) {
    write_metadata_if_needed(out, name, "gauge");
    let _ = writeln!(out, "{name} {}", crate::gofmt::format_g(value));
}

pub fn write_counter_u64(out: &mut String, name: &str, value: u64) {
    write_metadata_if_needed(out, name, "counter");
    let _ = writeln!(out, "{name} {value}");
}

pub fn write_counter_f64(out: &mut String, name: &str, value: f64) {
    write_metadata_if_needed(out, name, "counter");
    let _ = writeln!(out, "{name} {}", crate::gofmt::format_g(value));
}

fn metric_family(name: &str) -> &str {
    split_metric_name(name).0
}

fn split_metric_name(name: &str) -> (&str, &str) {
    name.split_at(name.find('{').unwrap_or(name.len()))
}

fn add_tag(name: &str, tag: &str) -> String {
    match name.strip_suffix('}') {
        None => format!("{name}{{{tag}}}"),
        Some(head) if head.ends_with('{') => format!("{head}{tag}}}"),
        Some(head) => format!("{head},{tag}}}"),
    }
}

/// Writes integral values without scientific notation, and ends the line.
fn write_float_or_int(out: &mut String, v: f64) {
    // Every float below 2^63 in magnitude fits into i64.
    let _ = if v.abs() < 9.2e18 && v.fract() == 0.0 {
        writeln!(out, "{}", v as i64)
    } else {
        writeln!(out, "{}", crate::gofmt::format_g(v))
    };
}

/// Declares a lazily registered static counter: `counter!(pub ROWS, "vm_rows_total");`
#[macro_export]
macro_rules! counter {
    ($vis:vis $ident:ident, $name:expr) => {
        $vis static $ident: std::sync::LazyLock<std::sync::Arc<$crate::metrics::Counter>> =
            std::sync::LazyLock::new(|| $crate::metrics::get_or_create_counter($name));
        $crate::inventory::submit! { $crate::metrics::Init(|| { std::sync::LazyLock::force(&$ident); }) }
    };
}

/// Like [`counter!`](crate::counter), for a float64 counter.
#[macro_export]
macro_rules! float_counter {
    ($vis:vis $ident:ident, $name:expr) => {
        $vis static $ident: std::sync::LazyLock<std::sync::Arc<$crate::metrics::FloatCounter>> =
            std::sync::LazyLock::new(|| $crate::metrics::get_or_create_float_counter($name));
        $crate::inventory::submit! { $crate::metrics::Init(|| { std::sync::LazyLock::force(&$ident); }) }
    };
}

#[cfg(test)]
mod tests;
