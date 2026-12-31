//! The args shared by the handlers.
use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use esm_http::httpserver::{Request, invalid_param_error};
use esm_http::httputil;
use esm_http::url::Values;
use esm_promql::searchutil::{Deadline, RequestArgs, get_extra_tag_filters, join_tag_filterss, parse_metric_selector};
use esm_promql::storage::TagFilter;
use esm_runtime::flag;
use esm_runtime::gofmt::Quoted;

use super::{DEFAULT_STEP, DeadlineFn, StartTime};

flag!(LATENCY_OFFSET: Duration, "search.latencyOffset", Duration::from_secs(30),
    "The time when data points become visible in query results after the collection. It can be overridden on per-query basis via latency_offset arg. Too small value can result in incomplete last points for query results");
flag!(MAX_LOOKBACK: Duration, "search.maxLookback", Duration::ZERO,
    "Synonym to -query.lookback-delta from Prometheus. The value is dynamically detected from interval between time series datapoints if not set. It can be overridden on per-query basis via max_lookback or lookback_delta arg. See also '-search.maxStalenessInterval' flag, which has the same meaning due to historical reasons");
flag!(MAX_STALENESS_INTERVAL: Duration, "search.maxStalenessInterval", Duration::ZERO,
    "The maximum interval for staleness calculations. By default, it is automatically calculated from the median interval between samples. This flag could be useful for tuning Prometheus data model closer to Influx-style data model. See https://prometheus.io/docs/prometheus/latest/querying/basics/#staleness for details. See also '-search.setLookbackToStep' flag");
flag!(SET_LOOKBACK_TO_STEP: bool, "search.setLookbackToStep", false,
    "Whether to fix lookback interval to 'step' query arg value. If set to true, the query model becomes closer to InfluxDB data model. If set to true, then -search.maxLookback and -search.maxStalenessInterval are ignored");
flag!(IGNORE_EXTRA_FILTERS_AT_LABELS_API: bool, "search.ignoreExtraFiltersAtLabelsAPI", false,
    "Whether to ignore match[], extra_filters and extra_label query args at /api/v1/labels and /api/v1/label/.../values . This may be useful for decreasing load on EsMetrics when extra filters match too many time series. The downside is that superfluous labels or series could be returned, which do not match the extra filters. See also -search.maxLabelsAPISeries and -search.maxLabelsAPIDuration");

/// The URL query and the form of a request.
pub(crate) struct Args {
    query: Values,
    form: Values,
}

fn all<'a>(values: &'a Values, key: &str) -> Vec<&'a str> {
    values.iter().filter(|(k, _)| *k == key).map(|(_, v)| v).collect()
}

impl Args {
    pub(crate) fn new(r: &mut Request) -> Self {
        // This parses the body, including a multipart form.
        r.form_value("");
        Self { query: r.query(), form: r.form().clone() }
    }
}

impl RequestArgs for Args {
    fn url_values(&self, key: &str) -> Option<Vec<&str>> {
        self.query.has(key).then(|| all(&self.query, key))
    }

    fn form_values(&self, key: &str) -> Vec<&str> {
        all(&self.form, key)
    }
}

/// Returns the deadline of the given kind.
pub(super) fn get_deadline(r: &mut Request, start: StartTime, f: DeadlineFn) -> Deadline {
    f(&Args::new(r), start.nanos)
}

/// The filters of the `extra_label` and `extra_filters` args.
pub(super) fn get_etfs(r: &mut Request) -> Result<Vec<Vec<TagFilter>>> {
    get_extra_tag_filters(&Args::new(r))
}

/// `strconv.Atoi`
pub(crate) fn atoi(s: &str) -> Result<i64> {
    s.parse().map_err(|e: std::num::ParseIntError| {
        use std::num::IntErrorKind::{NegOverflow, PosOverflow};
        let why = if matches!(e.kind(), PosOverflow | NegOverflow) { "value out of range" } else { "invalid syntax" };
        anyhow!("strconv.Atoi: parsing {}: {why}", Quoted(s))
    })
}

/// The `topN` arg, if any.
pub(super) fn get_top_n(r: &mut Request) -> Result<Option<i64>> {
    let s = r.form_value("topN");
    if s.is_empty() {
        return Ok(None);
    }
    let n = atoi(s).with_context(|| format!("cannot parse `topN` arg {}", Quoted(s)));
    n.map(Some).map_err(invalid_param_error)
}

/// The `limit` arg. Zero means no limit, like negative values.
pub(super) fn get_limit(r: &mut Request) -> Result<usize> {
    let limit = httputil::get_int(r, "limit").map_err(invalid_param_error)?;
    Ok(usize::try_from(limit).unwrap_or(0))
}

fn millis(d: Duration) -> i64 {
    i64::try_from(d.as_millis()).unwrap_or(i64::MAX)
}

pub(super) fn get_max_lookback(r: &mut Request) -> Result<i64> {
    let mut d = millis(*MAX_LOOKBACK.get());
    if d == 0 {
        d = millis(*MAX_STALENESS_INTERVAL.get());
    }
    // lookback_delta is the Prometheus name for max_lookback, which takes precedence.
    let use_prometheus_name = r.form_value("max_lookback").is_empty() && !r.form_value("lookback_delta").is_empty();
    let arg_key = if use_prometheus_name { "lookback_delta" } else { "max_lookback" };
    d = httputil::get_duration(r, arg_key, d)?;
    if *SET_LOOKBACK_TO_STEP.get() {
        d = httputil::get_duration(r, "step", d)?;
    }
    Ok(d)
}

pub(super) fn get_latency_offset_milliseconds(r: &mut Request) -> Result<i64> {
    // Zero latency offset may be useful for some use cases.
    // See https://github.com/VictoriaMetrics/VictoriaMetrics/issues/2061#issuecomment-1299109836
    httputil::get_duration(r, "latency_offset", millis(*LATENCY_OFFSET.get()))
}

pub(super) fn get_round_digits(r: &mut Request) -> i32 {
    let s = r.form_value("round_digits");
    // Values with this number of digits aren't rounded.
    const NO_ROUNDING: i32 = 100;
    match atoi(s) {
        Ok(n) => n.clamp(i64::from(i32::MIN), i64::from(NO_ROUNDING)) as i32,
        Err(_) => NO_ROUNDING,
    }
}

pub(super) fn get_tag_filterss_from_matches<S: AsRef<str>>(matches: &[S]) -> Result<Vec<Vec<TagFilter>>> {
    let mut tfss = Vec::with_capacity(matches.len());
    for m in matches {
        let m = m.as_ref();
        tfss.extend(parse_metric_selector(m).with_context(|| format!("cannot parse matches[]={m}"))?);
    }
    Ok(tfss)
}

/// The common args of all the `/api/v1/*` handlers: `start`, `end`, `match[]`, `extra_label`,
/// `extra_filters` and the deprecated `extra_filters[]`.
pub(super) struct CommonParams {
    pub(super) start: i64,
    pub(super) end: i64,
    pub(super) current_timestamp: i64,
    pub(super) filterss: Vec<Vec<TagFilter>>,
}

impl CommonParams {
    pub(super) fn is_default_time_range(&self) -> bool {
        self.start == 0 && self.current_timestamp - self.end < 1000
    }
}

pub(super) fn get_common_params(
    r: &mut Request,
    start_time: StartTime,
    require_non_empty_match: bool,
) -> Result<CommonParams> {
    get_common_params_internal(r, start_time, require_non_empty_match, false)
}

pub(super) fn get_common_params_for_labels_api(
    r: &mut Request,
    start_time: StartTime,
    require_non_empty_match: bool,
) -> Result<CommonParams> {
    let mut cp = get_common_params_internal(r, start_time, require_non_empty_match, true)?;
    if cp.start == 0 {
        cp.start = cp.end - DEFAULT_STEP;
    }
    Ok(cp)
}

fn get_common_params_internal(
    r: &mut Request,
    start_time: StartTime,
    require_non_empty_match: bool,
    is_labels_api: bool,
) -> Result<CommonParams> {
    /// Bigger timestamps overflow as nanoseconds.
    const MAX_TIMESTAMP: i64 = i64::MAX / 1_000_000;

    let start = httputil::get_time(r, "start", 0)?;
    let current_timestamp = start_time.millis();
    let end = httputil::get_time(r, "end", current_timestamp)?.min(MAX_TIMESTAMP).max(start);
    let args = Args::new(r);
    let mut matches = args.form_values("match[]");
    matches.extend(args.form_values("match"));
    if require_non_empty_match && matches.is_empty() {
        return Err(anyhow!("missing `match[]` arg"));
    }
    let mut filterss = get_tag_filterss_from_matches(&matches)?;
    if !filterss.is_empty() || !is_labels_api || !*IGNORE_EXTRA_FILTERS_AT_LABELS_API.get() {
        // If there are filters, then extra ones can only reduce the number of matching series,
        // so there is no sense in ignoring them.
        filterss = join_tag_filterss(filterss, get_extra_tag_filters(&args)?);
    }
    Ok(CommonParams { start, end, current_timestamp, filterss })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(url: &str) -> Request {
        Request::new("GET", url).unwrap()
    }

    #[test]
    fn get_max_lookback_success() {
        let f = |url: &str, expected: i64| assert_eq!(get_max_lookback(&mut request(url)).unwrap(), expected, "{url}");
        f("http://localhost", 0);
        f("http://localhost?max_lookback=2m", 120_000);
        f("http://localhost?lookback_delta=1m", 60_000);
        f("http://localhost?lookback_delta=30", 30_000);
        f("http://localhost?max_lookback=2m&lookback_delta=1m", 120_000);
    }

    #[test]
    fn get_max_lookback_failure() {
        let f = |url: &str| assert!(get_max_lookback(&mut request(url)).is_err(), "{url}");
        f("http://localhost?lookback_delta=foo");
        f("http://localhost?lookback_delta=-1m");
    }

    #[test]
    fn get_latency_offset_milliseconds_success() {
        let f = |url: &str, expected: i64| {
            assert_eq!(get_latency_offset_milliseconds(&mut request(url)).unwrap(), expected, "{url}");
        };
        f("http://localhost", millis(*LATENCY_OFFSET.get()));
        f("http://localhost?latency_offset=1.234s", 1234);
    }

    #[test]
    fn get_latency_offset_milliseconds_failure() {
        assert!(get_latency_offset_milliseconds(&mut request("http://localhost?latency_offset=foobar")).is_err());
    }

    #[test]
    fn common_params() {
        let start_time = StartTime { nanos: 1_700_000_000_123_000_000, monotonic_nanos: 0 };
        let f = |url: &str| get_common_params(&mut request(url), start_time, true);
        let cp = f("/federate?match[]=foo&match={a=\"b\"}&extra_label=c=d").unwrap();
        assert!(cp.is_default_time_range());
        assert_eq!((cp.start, cp.end, cp.filterss.len()), (0, 1_700_000_000_000, 2));
        assert!(cp.filterss.iter().all(|tfs| tfs.len() == 2 && tfs[1].key == b"c"));
        let cp = f("/federate?match[]=foo&start=1600000000&end=1500000000").unwrap();
        assert!(!cp.is_default_time_range());
        assert_eq!((cp.start, cp.end), (1_600_000_000_000, 1_600_000_000_000));
        assert_eq!(f("/federate").err().unwrap().to_string(), "missing `match[]` arg");
        assert!(f("/federate?match[]=foo{").err().unwrap().to_string().starts_with("cannot parse matches[]=foo{"));

        let cp = get_common_params_for_labels_api(&mut request("/api/v1/labels"), start_time, false).unwrap();
        assert_eq!((cp.start, cp.end), (1_700_000_000_000 - DEFAULT_STEP, 1_700_000_000_000));
    }

    #[test]
    fn round_digits() {
        let f = |url: &str| get_round_digits(&mut request(url));
        assert_eq!((f("/"), f("/?round_digits=2"), f("/?round_digits=x"), f("/?round_digits=-1")), (100, 2, 100, -1));
    }
}
