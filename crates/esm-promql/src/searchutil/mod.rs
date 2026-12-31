//! Port of `app/vmselect/searchutil`: query deadlines and tag filters of requests.

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use esm_runtime::flagutil::Bytes;
use esm_runtime::{clock, flag, gofmt};
use metricsql::{Expr, LabelFilter};

use crate::gocompat::math::float_to_int;
use crate::gocompat::strconv::parse_float;
use crate::promql::CanceledError;
use crate::storage::TagFilter;

flag!(pub MAX_EXPORT_DURATION: Duration, "search.maxExportDuration", Duration::from_secs(30 * 24 * 3600),
    "The maximum duration for /api/v1/export call");
flag!(pub MAX_DELETE_DURATION: Duration, "search.maxDeleteDuration", Duration::from_secs(5 * 60),
    "The maximum duration for /api/v1/admin/tsdb/delete_series call");
flag!(pub MAX_QUERY_DURATION: Duration, "search.maxQueryDuration", Duration::from_secs(30),
    "The maximum duration for query execution. It can be overridden to a smaller value on a per-query basis via 'timeout' query arg");
flag!(pub MAX_STATUS_REQUEST_DURATION: Duration, "search.maxStatusRequestDuration", Duration::from_secs(5 * 60),
    "The maximum duration for /api/v1/status/* requests");
flag!(pub MAX_LABELS_API_DURATION: Duration, "search.maxLabelsAPIDuration", Duration::from_secs(5),
    "The maximum duration for /api/v1/labels, /api/v1/label/.../values and /api/v1/series requests. See also -search.maxLabelsAPISeries and -search.ignoreExtraFiltersAtLabelsAPI");
flag!(pub MAX_QUERY_LEN: Bytes, "search.maxQueryLen", Bytes::new(16 * 1024),
    "The maximum search query length in bytes");

/// The args of an HTTP request, as `http.Request` exposes them in Go.
pub trait RequestArgs {
    /// `r.URL.Query()[key]`
    fn url_values(&self, key: &str) -> Option<Vec<&str>>;

    /// `r.Form[key]`: the values of the POST body followed by the ones of the URL.
    fn form_values(&self, key: &str) -> Vec<&str>;

    /// `r.FormValue(key)`
    fn form_value(&self, key: &str) -> &str {
        self.form_values(key).first().copied().unwrap_or("")
    }
}

const MAX_DURATION_MSECS: i64 = 100 * 365 * 24 * 3600 * 1000;

/// `httputil.GetDuration`: the duration arg in milliseconds.
fn get_duration(r: &dyn RequestArgs, arg_key: &str, default_value: i64) -> Result<i64> {
    let arg = r.form_value(arg_key);
    // Grafana may send an undefined value.
    if arg.is_empty() || arg == "undefined" {
        return Ok(default_value);
    }
    let secs = match parse_float(arg) {
        Ok(secs) => secs,
        Err(_) => {
            let nanos = esm_util::timeutil::parse_duration(arg)
                .with_context(|| format!("cannot parse {}={}", gofmt::quote(arg_key), gofmt::quote(arg)))?;
            nanos as f64 / 1e9
        }
    };
    let msecs = float_to_int(secs * 1e3);
    if msecs <= 0 || msecs > MAX_DURATION_MSECS {
        bail!("{arg_key}={msecs}ms is out of allowed range [1ms ... {MAX_DURATION_MSECS}ms]");
    }
    Ok(msecs)
}

/// Returns the `timeout` arg in milliseconds, limited by `max`.
fn timeout_msecs(r: &dyn RequestArgs, max: Duration) -> i64 {
    let max = max.as_millis() as i64;
    let d = get_duration(r, "timeout", 0).unwrap_or(0);
    if d <= 0 || d > max { max } else { d }
}

/// Returns the maximum duration for the query of `r`.
pub fn get_max_query_duration(r: &dyn RequestArgs) -> Duration {
    Duration::from_millis(timeout_msecs(r, *MAX_QUERY_DURATION.get()).max(0) as u64)
}

/// The deadline of a query with the timeout which produced it. It also carries the
/// cancellation of the query, so it stands in for Go's request context: all the clones are
/// canceled together.
#[derive(Clone, Debug)]
pub struct Deadline {
    /// Unix timestamp in seconds.
    deadline: u64,
    timeout: Duration,
    /// The flag which increases the timeout.
    flag_hint: &'static str,
    canceled: Arc<AtomicBool>,
}

/// The default deadline never expires.
impl Default for Deadline {
    fn default() -> Self {
        Self { deadline: u64::MAX, timeout: Duration::ZERO, flag_hint: "", canceled: Arc::default() }
    }
}

impl Deadline {
    /// `start_nanos` is the unix time of the start of the request.
    pub fn new(start_nanos: i64, timeout: Duration, flag_hint: &'static str) -> Self {
        let end = i128::from(start_nanos) + timeout.as_nanos() as i128;
        Self { deadline: end.div_euclid(1_000_000_000) as u64, timeout, flag_hint, canceled: Arc::default() }
    }

    /// The deadline as a unix timestamp in seconds.
    pub fn deadline_timestamp(&self) -> u64 {
        self.deadline
    }

    /// Whether the time of the query is up. See [`Deadline::is_done`].
    pub fn exceeded(&self) -> bool {
        clock::now_secs() >= self.deadline
    }

    /// Stops the query, for instance because its client has disconnected. It has no effect
    /// after the deadline, since the first error of a context stays.
    pub fn cancel(&self) {
        if !self.exceeded() {
            self.canceled.store(true, Ordering::Relaxed);
        }
    }

    /// Whether the query must stop, because it was canceled or its time is up.
    pub fn is_done(&self) -> bool {
        self.canceled.load(Ordering::Relaxed) || self.exceeded()
    }

    /// The error of a query which must stop (`AnnotateContextError(ctx)`). A cancellation is a
    /// [`CanceledError`].
    pub fn err(&self) -> Option<anyhow::Error> {
        if self.canceled.load(Ordering::Relaxed) {
            return Some(anyhow::Error::new(CanceledError));
        }
        self.exceeded().then(|| self.exceeded_error())
    }

    /// The error of a request which has exceeded this deadline (`AnnotateContextError`).
    pub fn exceeded_error(&self) -> anyhow::Error {
        anyhow!("request timeout reached: {self}: context deadline exceeded")
    }
}

impl fmt::Display for Deadline {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let timeout = self.timeout.as_secs_f64();
        let start = self.deadline as f64 - timeout;
        let elapsed = clock::now_nanos() as f64 / 1e9 - start;
        write!(f, "{timeout:.3} seconds (elapsed {elapsed:.3} seconds)")?;
        if elapsed / timeout > 0.9 && !self.flag_hint.is_empty() {
            write!(f, "; the timeout can be adjusted with `{}` command-line flag", self.flag_hint)?;
        }
        Ok(())
    }
}

fn deadline_with_max(r: &dyn RequestArgs, start_nanos: i64, max: Duration, flag_hint: &'static str) -> Deadline {
    let timeout = Duration::from_millis(timeout_msecs(r, max).max(0) as u64);
    Deadline::new(start_nanos, timeout, flag_hint)
}

/// The deadline for the query of `r`.
pub fn get_deadline_for_query(r: &dyn RequestArgs, start_nanos: i64) -> Deadline {
    deadline_with_max(r, start_nanos, *MAX_QUERY_DURATION.get(), "-search.maxQueryDuration")
}

/// The deadline for a request to `/api/v1/status/*`.
pub fn get_deadline_for_status_request(r: &dyn RequestArgs, start_nanos: i64) -> Deadline {
    deadline_with_max(r, start_nanos, *MAX_STATUS_REQUEST_DURATION.get(), "-search.maxStatusRequestDuration")
}

/// The deadline for a request to `/api/v1/export`.
pub fn get_deadline_for_export(r: &dyn RequestArgs, start_nanos: i64) -> Deadline {
    deadline_with_max(r, start_nanos, *MAX_EXPORT_DURATION.get(), "-search.maxExportDuration")
}

/// The deadline for a request to `/api/v1/labels`, `/api/v1/label/.../values` or `/api/v1/series`.
pub fn get_deadline_for_labels_api(r: &dyn RequestArgs, start_nanos: i64) -> Deadline {
    deadline_with_max(r, start_nanos, *MAX_LABELS_API_DURATION.get(), "-search.maxLabelsAPIDuration")
}

/// The deadline for a request to `/api/v1/admin/tsdb/delete_series`.
pub fn get_deadline_for_delete(r: &dyn RequestArgs, start_nanos: i64) -> Deadline {
    deadline_with_max(r, start_nanos, *MAX_DELETE_DURATION.get(), "-search.maxDeleteDuration")
}

/// The maximum number of filter sets which merging `extra_label` and `extra_filters` may
/// produce, since every `extra_filters` arg with `or` filters multiplies it.
const MAX_EXTRA_TAG_FILTERSS: usize = 1000;

/// Returns the label filters of the `extra_label`, `extra_filters` and deprecated
/// `extra_filters[]` args. All of them are merged with "and", so every arg can only narrow
/// down the set of series. URL args have precedence over post form args, and empty values
/// are ignored.
pub fn get_extra_tag_filters(r: &dyn RequestArgs) -> Result<Vec<Vec<TagFilter>>> {
    // The query param takes precedence in order to simplify security enforcement policies.
    let param = |key: &str| r.url_values(key).unwrap_or_else(|| r.form_values(key));

    let mut tag_filters = Vec::new();
    for m in param("extra_label") {
        if m.is_empty() {
            continue;
        }
        let Some((mut key, value)) = m.split_once('=') else {
            bail!("`extra_label` query arg must have the format `name=value`; got {}", gofmt::quote(m));
        };
        if key == "__name__" {
            // This is required for storage search.
            key = "";
        }
        tag_filters.push(TagFilter { key: key.into(), value: value.into(), ..Default::default() });
    }
    let mut extra_filters = param("extra_filters");
    extra_filters.extend(param("extra_filters[]"));
    let mut etfs = if tag_filters.is_empty() { Vec::new() } else { vec![tag_filters] };
    for extra_filter in extra_filters {
        if extra_filter.is_empty() {
            continue;
        }
        let tfss = parse_metric_selector(extra_filter)
            .with_context(|| format!("cannot parse extra_filters={extra_filter}"))?;
        etfs = join_tag_filterss(etfs, tfss);
        etfs = remove_impossible_tag_filterss(etfs);
        if etfs.len() > MAX_EXTRA_TAG_FILTERSS {
            bail!(
                "too many filter sets after merging extra_label and extra_filters args: {}; the maximum allowed is {MAX_EXTRA_TAG_FILTERSS}; reduce the number of `or` filters in extra_filters args",
                etfs.len()
            );
        }
    }
    Ok(etfs)
}

/// Removes the filter sets which cannot match any series. If none can, the first one is kept,
/// since an empty result means "match all the series".
fn remove_impossible_tag_filterss(mut tfss: Vec<Vec<TagFilter>>) -> Vec<Vec<TagFilter>> {
    if !tfss.is_empty() && tfss.iter().all(|tfs| is_impossible_tag_filters(tfs)) {
        tfss.truncate(1);
    } else {
        tfss.retain(|tfs| !is_impossible_tag_filters(tfs));
    }
    tfss
}

/// Checks the exact filters only: `{k="a",k="b"}` and `{k="a",k!="a"}` match nothing.
fn is_impossible_tag_filters(tfs: &[TagFilter]) -> bool {
    tfs.iter().enumerate().any(|(i, a)| {
        !a.is_regexp
            && !a.is_negative
            && tfs
                .iter()
                .enumerate()
                .any(|(j, b)| i != j && !b.is_regexp && a.key == b.key && b.is_negative == (a.value == b.value))
    })
}

/// Adds `etfs` to every `src` filter set.
pub fn join_tag_filterss(src: Vec<Vec<TagFilter>>, etfs: Vec<Vec<TagFilter>>) -> Vec<Vec<TagFilter>> {
    if src.is_empty() {
        return etfs;
    }
    if etfs.is_empty() {
        return src;
    }
    let mut dst = Vec::with_capacity(src.len() * etfs.len());
    for tf in &src {
        for etf in &etfs {
            dst.push(tf.iter().chain(etf).cloned().collect());
        }
    }
    dst
}

/// Parses a PromQL metric selector.
pub fn parse_metric_selector(s: &str) -> Result<Vec<Vec<TagFilter>>> {
    let expr = metricsql::parse(s)?;
    let Expr::Metric(me) = expr else {
        bail!("expecting metricSelector; got {}", gofmt::quote(&expr.to_string()));
    };
    if me.label_filterss.is_empty() {
        bail!("labelFilterss cannot be empty");
    }
    Ok(to_tag_filterss(&me.label_filterss))
}

/// Converts or-delimited label filters into tag filters.
pub fn to_tag_filterss(lfss: &[Vec<LabelFilter>]) -> Vec<Vec<TagFilter>> {
    lfss.iter().map(|lfs| lfs.iter().map(to_tag_filter).collect()).collect()
}

fn to_tag_filter(src: &LabelFilter) -> TagFilter {
    // An empty key for the metric name is required for storage search.
    let key = if src.label == b"__name__" { Vec::new() } else { src.label.clone() };
    TagFilter { key, value: src.value.clone(), is_regexp: src.is_regexp, is_negative: src.is_negative }
}

/// The value of `-search.maxQueryLen`.
pub fn get_max_query_len() -> usize {
    usize::try_from(MAX_QUERY_LEN.get().int_n()).unwrap_or(0)
}

#[cfg(test)]
mod tests;
