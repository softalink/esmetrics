//! `lib/timeserieslimits`: limits on labels of ingested series and on the size of metadata.
//!
//! Labels are passed as (name, value) pairs, so the package doesn't depend on parsers of particular protocols.
use std::sync::atomic::{AtomicI64, AtomicU64, AtomicUsize, Ordering::Relaxed};

use esm_runtime::{clock, fatalf, metrics, warnf};

use crate::storage::quote::quote_bytes;

/// The maximum number of labels per each timeseries. Zero disables the limit.
static MAX_LABELS_PER_TIMESERIES: AtomicUsize = AtomicUsize::new(0);
/// The maximum length of label name. Zero disables the limit.
static MAX_LABEL_NAME_LEN: AtomicUsize = AtomicUsize::new(0);
/// The maximum length of label value. Zero disables the limit.
static MAX_LABEL_VALUE_LEN: AtomicUsize = AtomicUsize::new(0);

/// The maximum size of string fields in metrics metadata.
///
/// See <https://github.com/VictoriaMetrics/VictoriaMetrics/issues/11128>
const METRIC_METADATA_MAX_FIELD_VALUE_SIZE: usize = u16::MAX as usize;

/// The number of ignored items, and the limiter for messages about them.
struct Ignored {
    count: AtomicU64,
    log: &'static LogTicker,
}

impl Ignored {
    const fn new(log: &'static LogTicker) -> Self {
        Self { count: AtomicU64::new(0), log }
    }

    /// Registers an ignored item. Returns true if it must be logged.
    fn register(&self) -> bool {
        self.count.fetch_add(1, Relaxed);
        self.log.is_due()
    }
}

/// Allows a message once per 5 seconds.
///
/// `logger::with_throttler` isn't used, since it needs a formatted message, which is expensive to build.
struct LogTicker(AtomicI64);

impl LogTicker {
    const INTERVAL_NANOS: i64 = 5_000_000_000;

    fn is_due(&self) -> bool {
        let now = clock::monotonic_nanos();
        let next = self.0.load(Relaxed);
        now >= next && self.0.compare_exchange(next, now + Self::INTERVAL_NANOS, Relaxed, Relaxed).is_ok()
    }
}

static TOO_MANY_LABELS_LOG: LogTicker = LogTicker(AtomicI64::new(0));
static TOO_LONG_NAME_LOG: LogTicker = LogTicker(AtomicI64::new(0));
static TOO_LONG_VALUE_LOG: LogTicker = LogTicker(AtomicI64::new(0));

static TOO_MANY_LABELS: Ignored = Ignored::new(&TOO_MANY_LABELS_LOG);
static TOO_LONG_LABEL_NAME: Ignored = Ignored::new(&TOO_LONG_NAME_LOG);
static TOO_LONG_LABEL_VALUE: Ignored = Ignored::new(&TOO_LONG_VALUE_LOG);
static TOO_LONG_METADATA_VALUE: Ignored = Ignored::new(&TOO_LONG_VALUE_LOG);

/// Checks if limits are within the supported range and prepares the package for usage.
pub fn must_init(max_labels_per_timeseries: usize, max_label_name_len: i64, max_label_value_len: i64) {
    let must_be_in_range = |name: &str, limit: i64| match u16::try_from(limit) {
        Ok(limit) if limit > 0 => usize::from(limit),
        _ => fatalf!("incorrect limit: {:?} value: {}, must be in range 1..{}", name, limit, u16::MAX),
    };
    let max_label_name_len = must_be_in_range("maxLabelNameLen", max_label_name_len);
    let max_label_value_len = must_be_in_range("maxLabelValueLen", max_label_value_len);
    init(max_labels_per_timeseries, max_label_name_len, max_label_value_len);
}

/// Prepares the package for usage.
pub fn init(max_labels_per_timeseries: usize, max_label_name_len: usize, max_label_value_len: usize) {
    MAX_LABELS_PER_TIMESERIES.store(max_labels_per_timeseries, Relaxed);
    MAX_LABEL_NAME_LEN.store(max_label_name_len, Relaxed);
    MAX_LABEL_VALUE_LEN.store(max_label_value_len, Relaxed);
    let ignored: [(&str, &'static Ignored); 4] = [
        ("too_many_labels", &TOO_MANY_LABELS),
        ("too_long_label_name", &TOO_LONG_LABEL_NAME),
        ("too_long_label_value", &TOO_LONG_LABEL_VALUE),
        ("too_long_metric_metadata_value", &TOO_LONG_METADATA_VALUE),
    ];
    for (reason, ignored) in ignored {
        let name = format!("vm_rows_ignored_total{{reason=\"{reason}\"}}");
        metrics::get_or_create_gauge(&name, || ignored.count.load(Relaxed) as f64);
    }
}

/// Returns true if any of limits is configured.
pub fn enabled() -> bool {
    [&MAX_LABELS_PER_TIMESERIES, &MAX_LABEL_NAME_LEN, &MAX_LABEL_VALUE_LEN].iter().any(|limit| limit.load(Relaxed) > 0)
}

/// Checks if (name, value) `labels` exceed one of the limits:
/// - Maximum allowed labels limit
/// - Maximum allowed label name length limit
/// - Maximum allowed label value length limit
///
/// Increments metrics and shows warning in logs.
pub fn is_exceeding<'a>(labels: impl ExactSizeIterator<Item = (&'a [u8], &'a [u8])> + Clone) -> bool {
    let max_labels = MAX_LABELS_PER_TIMESERIES.load(Relaxed);
    if max_labels > 0 && labels.len() > max_labels {
        if TOO_MANY_LABELS.register() {
            warnf!(
                "ignoring series with {} labels for {}; either reduce the number of labels for this metric or increase -maxLabelsPerTimeseries={} cmd-line flag value",
                labels.len(),
                labels_to_string(labels),
                max_labels
            );
        }
        return true;
    }
    let max_name_len = MAX_LABEL_NAME_LEN.load(Relaxed);
    let max_value_len = MAX_LABEL_VALUE_LEN.load(Relaxed);
    if max_name_len == 0 && max_value_len == 0 {
        return false;
    }
    for (name, value) in labels.clone() {
        if max_name_len > 0 && name.len() > max_name_len {
            if TOO_LONG_LABEL_NAME.register() {
                warnf!(
                    "ignoring series with label {} for {}; label name length={} exceeds max allowed {} - consider reducing label name length.",
                    quote_bytes(name),
                    labels_to_string(labels),
                    name.len(),
                    max_name_len
                );
            }
            return true;
        }
        if max_value_len > 0 && value.len() > max_value_len {
            if TOO_LONG_LABEL_VALUE.register() {
                warnf!(
                    "ignoring series with {}={} label for {}; label value length={} exceeds -maxLabelValueLen={}; either reduce the label value length or increase -maxLabelValueLen command-line flag value",
                    String::from_utf8_lossy(name),
                    quote_bytes(value),
                    labels_to_string(labels),
                    value.len(),
                    max_value_len
                );
            }
            return true;
        }
    }
    false
}

/// `prompb.LabelsToString`
fn labels_to_string<'a>(labels: impl Iterator<Item = (&'a [u8], &'a [u8])>) -> String {
    let mut labels: Vec<_> = labels.collect();
    labels.sort_by_key(|(name, _)| *name);
    let labels: Vec<_> = labels
        .iter()
        .map(|(name, value)| {
            let name = if name.is_empty() { b"__name__" } else { *name };
            format!("{}={}", String::from_utf8_lossy(name), quote_bytes(value))
        })
        .collect();
    format!("{{{}}}", labels.join(","))
}

/// Returns true if any of (name, value) `fields` of the metadata for `metric_name` exceeds the 64KiB limit.
fn is_any_field_exceeding(metric_name: &[u8], fields: &[(&str, &[u8])]) -> bool {
    let Some((field_name, value)) = fields.iter().find(|(_, value)| value.len() > METRIC_METADATA_MAX_FIELD_VALUE_SIZE)
    else {
        return false;
    };
    if TOO_LONG_METADATA_VALUE.register() {
        warnf!(
            "ignoring metric metadata with metric name {}; field {:?} value length={} exceeds {} limit; reduce the size of field at metric metadata source.",
            quote_bytes(metric_name),
            field_name,
            value.len(),
            METRIC_METADATA_MAX_FIELD_VALUE_SIZE
        );
    }
    true
}

/// Returns true if `help`, `metric_family_name` or `unit` size exceeds the 64KiB limit.
///
/// Additionally, it increments the corresponding metrics and prints warning messages to the log.
pub fn is_metric_metadata_exceeding(metric_family_name: &[u8], help: &[u8], unit: &[u8]) -> bool {
    is_any_field_exceeding(
        metric_family_name,
        &[("help", help), ("metricFamilyName", metric_family_name), ("unit", unit)],
    )
}

/// Returns true if `help` or `metric` size of Prometheus metadata exceeds the 64KiB limit.
///
/// Additionally, it increments the corresponding metrics and prints warning messages to the log.
pub fn is_prometheus_metadata_exceeding(metric: &[u8], help: &[u8]) -> bool {
    is_any_field_exceeding(metric, &[("help", help), ("metric", metric)])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits() {
        let f = |labels: &[(&str, &str)], want: bool| {
            let labels: Vec<_> = labels.iter().map(|(k, v)| (k.as_bytes(), v.as_bytes())).collect();
            assert_eq!(is_exceeding(labels.iter().copied()), want, "{labels:?}");
        };
        assert!(!enabled());
        f(&[("name", "value"); 100], false);

        init(2, 5, 6);
        assert!(enabled());
        f(&[("name", "value"); 2], false);
        f(&[("name", "value"); 3], true);
        f(&[("name12", "value")], true);
        f(&[("name1", "value12")], true);
        f(&[("name1", "value1")], false);
        let mut out = String::new();
        metrics::write_prometheus(&mut out);
        for reason in ["too_many_labels", "too_long_label_name", "too_long_label_value"] {
            assert!(out.contains(&format!("vm_rows_ignored_total{{reason=\"{reason}\"}} 1\n")), "{out}");
        }

        let big = vec![b'x'; 65536];
        assert!(!is_metric_metadata_exceeding(b"foo", &big[1..], b"bar"));
        assert!(is_metric_metadata_exceeding(b"foo", &big, b"bar"));
        assert!(is_metric_metadata_exceeding(b"foo", b"", &big));
        assert!(is_prometheus_metadata_exceeding(&big, b""));
        assert!(!is_prometheus_metadata_exceeding(b"foo", b"bar"));
    }

    #[test]
    fn labels_to_string() {
        let labels: [(&[u8], &[u8]); 3] = [(b"foo", b"b\"ar"), (b"", b"metric"), (b"a", b"\xff")];
        assert_eq!(super::labels_to_string(labels.into_iter()), r#"{__name__="metric",a="\xff",foo="b\"ar"}"#);
    }
}
