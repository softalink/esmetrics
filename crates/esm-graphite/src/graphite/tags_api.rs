//! Port of `tags_api.go` and the `tag*_response.qtpl` templates.
//!
//! See <https://graphite.readthedocs.io/en/stable/tags.html>

use std::collections::BTreeSet;
use std::io::Write as _;
use std::sync::Arc;

use anyhow::{Context, Result, anyhow, bail};
use esm_http::httpserver::{Request, ResponseWriter};
use esm_http::httputil::get_int;
use esm_promql::product::QueryTenants;
use esm_promql::promql::SearchQuery;
use esm_promql::searchutil::{Deadline, get_extra_tag_filters, join_tag_filterss};
use esm_promql::storage::{MetricName, TagFilter};
use esm_protocol::protoparser::graphite::unmarshal_metric_and_tags;
use esm_runtime::querytracer::Tracer;
use esm_runtime::{flag, gofmt};
use esm_util::stringsutil::json_string;

use super::metrics_api::{json_strings, jsonp_arg, write_response};
use super::request::Args;
use super::series::max_graphite_series;
use super::source::search_query_string;
use super::storage::{GraphiteStorage, MetricNameRow};
use crate::product::partial_field;

flag!(MAX_GRAPHITE_TAG_KEYS: i64, "search.maxGraphiteTagKeys", 100_000,
    "The maximum number of tag keys returned from Graphite API, which returns tags. \
     See https://docs.victoriametrics.com/victoriametrics/integrations/graphite/#tags-api");
flag!(MAX_GRAPHITE_TAG_VALUES: i64, "search.maxGraphiteTagValues", 100_000,
    "The maximum number of tag values returned from Graphite API, which returns tag values. \
     See https://docs.victoriametrics.com/victoriametrics/integrations/graphite/#tags-api");

super::request_duration!(TAGS_TAG_SERIES_DURATION, "/tags/tagSeries");
super::request_duration!(TAGS_TAG_MULTI_SERIES_DURATION, "/tags/tagMultiSeries");
super::request_duration!(TAGS_AUTO_COMPLETE_VALUES_DURATION, "/tags/autoComplete/values");
super::request_duration!(TAGS_AUTO_COMPLETE_TAGS_DURATION, "/tags/autoComplete/tags");
super::request_duration!(TAGS_FIND_SERIES_DURATION, "/tags/findSeries");
super::request_duration!(TAG_VALUES_DURATION, "/tags/<tag_name>");
super::request_duration!(TAGS_DURATION, "/tags");

fn tracer() -> Tracer {
    Tracer::new(false, format_args!(""))
}

/// The limit of a flag; negative values mean no limit, like zero.
fn limit_of(n: i64) -> usize {
    usize::try_from(n).unwrap_or(0)
}

fn truncate_to(v: &mut Vec<String>, limit: i64) {
    if limit > 0 && (limit as u64) < v.len() as u64 {
        v.truncate(limit as usize);
    }
}

/// The metric name and tags of a `metric[;tag=value]*` path.
fn parse_path(path: &str) -> Result<(String, Vec<(String, String)>)> {
    let lossy = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
    let mut tags = Vec::new();
    let metric = unmarshal_metric_and_tags(path.as_bytes(), &mut tags)
        .with_context(|| format!("cannot parse path={}", gofmt::quote(path)))?;
    Ok((lossy(&metric), tags.iter().map(|t| (lossy(&t.name), lossy(&t.value))).collect()))
}

/// Handles `/tags/delSeries`.
pub fn tags_del_series_handler(
    storage: &Arc<dyn GraphiteStorage>,
    deadline: &Deadline,
    start_nanos: i64,
    w: &mut ResponseWriter,
    r: &mut Request,
) -> Result<()> {
    let args = Args::new(r);
    let now = start_nanos / 1_000_000;
    let etfs = get_extra_tag_filters(&args).context("cannot setup tag filters")?;
    let mut total_deleted = 0;
    for path in args.all("path") {
        let (metric, tags) = parse_path(&path)?;
        let mut tfs = vec![TagFilter { value: metric.into_bytes(), ..Default::default() }];
        tfs.extend(tags.into_iter().map(|(k, v)| TagFilter {
            key: k.into_bytes(),
            value: v.into_bytes(),
            ..Default::default()
        }));
        let sq = SearchQuery::new(storage.tenants(), 0, now, join_tag_filterss(vec![tfs], etfs.clone()), 0);
        total_deleted += storage
            .delete_series(&tracer(), &sq, deadline)
            .with_context(|| format!("cannot delete series for {}", gofmt::quote(&search_query_string(&sq))))?;
    }
    w.set_header("Content-Type", "application/json");
    w.write_all(if total_deleted > 0 { b"true" } else { b"false" })?;
    Ok(())
}

/// Handles `/tags/tagSeries`.
pub fn tags_tag_series_handler(
    storage: &Arc<dyn GraphiteStorage>,
    deadline: &Deadline,
    start_nanos: i64,
    w: &mut ResponseWriter,
    r: &mut Request,
) -> Result<()> {
    register_metrics(storage, deadline, start_nanos, w, r, false)
}

/// Handles `/tags/tagMultiSeries`.
pub fn tags_tag_multi_series_handler(
    storage: &Arc<dyn GraphiteStorage>,
    deadline: &Deadline,
    start_nanos: i64,
    w: &mut ResponseWriter,
    r: &mut Request,
) -> Result<()> {
    register_metrics(storage, deadline, start_nanos, w, r, true)
}

fn register_metrics(
    storage: &Arc<dyn GraphiteStorage>,
    deadline: &Deadline,
    start_nanos: i64,
    w: &mut ResponseWriter,
    r: &mut Request,
    is_json_response: bool,
) -> Result<()> {
    let timestamp = start_nanos / 1_000_000;
    let mut rows = Vec::new();
    let mut canonical_paths = Vec::new();
    for path in Args::new(r).all("path") {
        let (metric, mut tags) = parse_path(&path)?;
        // See https://graphite.readthedocs.io/en/stable/tags.html#adding-series-to-the-tagdb
        tags.sort_by(|a, b| a.0.cmp(&b.0));
        let mut canonical = metric.clone();
        for (k, v) in &tags {
            canonical.push_str(&format!(";{k}={v}"));
        }
        canonical_paths.push(canonical);
        tags.insert(0, ("__name__".to_owned(), metric));
        rows.push(MetricNameRow { labels: tags, timestamp });
    }
    storage.register_metric_names(&tracer(), &rows, deadline)?;
    let mut body = json_strings(&canonical_paths);
    if is_json_response {
        w.set_header("Content-Type", "application/json");
    } else {
        w.set_header("Content-Type", "text/plain; charset=utf-8");
        body = body[1..body.len() - 1].to_owned();
    }
    w.write_all(body.as_bytes())?;
    if is_json_response {
        TAGS_TAG_MULTI_SERIES_DURATION.update_duration(start_nanos);
    } else {
        TAGS_TAG_SERIES_DURATION.update_duration(start_nanos);
    }
    Ok(())
}

/// The `limit` arg of the auto-complete APIs, which is 100 by default.
fn auto_complete_limit(r: &mut Request) -> Result<i64> {
    let limit = get_int(r, "limit")?;
    Ok(if limit <= 0 { 100 } else { limit })
}

/// `regexp.QuoteMeta`, which Graphite applies to the prefixes.
fn quote_meta(s: &str) -> String {
    let mut dst = String::with_capacity(s.len());
    for c in s.chars() {
        if "\\.+*?()|[]{}^$".contains(c) {
            dst.push('\\');
        }
        dst.push(c);
    }
    dst
}

fn search_by_exprs(
    storage: &Arc<dyn GraphiteStorage>,
    deadline: &Deadline,
    start_nanos: i64,
    etfs: Vec<Vec<TagFilter>>,
    exprs: &[String],
    max_metrics: usize,
) -> Result<Vec<MetricName>> {
    let sq = get_search_query_for_exprs(storage.tenants(), start_nanos / 1_000_000, etfs, exprs, max_metrics)?;
    storage
        .search_metric_names(&tracer(), &sq, deadline)
        .with_context(|| format!("cannot fetch metric names for {}", gofmt::quote(&search_query_string(&sq))))
}

/// Handles `/tags/autoComplete/values`.
pub fn tags_auto_complete_values_handler(
    storage: &Arc<dyn GraphiteStorage>,
    deadline: &Deadline,
    start_nanos: i64,
    w: &mut ResponseWriter,
    r: &mut Request,
) -> Result<()> {
    let jsonp = jsonp_arg(r)?;
    let limit = auto_complete_limit(r)?;
    let mut tag = r.form_value("tag").to_owned();
    if tag.is_empty() {
        bail!("missing `tag` query arg");
    }
    let value_prefix = r.form_value("valuePrefix").to_owned();
    let args = Args::new(r);
    let exprs = args.all("expr");
    let etfs = get_extra_tag_filters(&args).context("cannot setup tag filters")?;
    let max = limit_of(*MAX_GRAPHITE_TAG_VALUES.get());
    let tag_values = if exprs.is_empty() && etfs.is_empty() {
        storage.graphite_tag_values(&tracer(), &tag, &quote_meta(&value_prefix), max, deadline)?
    } else {
        // Apply the `expr` filters by searching the metric names.
        let names = search_by_exprs(storage, deadline, start_nanos, etfs, &exprs, max)?;
        if tag == "name" {
            tag = "__name__".to_owned();
        }
        let values: BTreeSet<String> = names
            .iter()
            .map(|mn| mn.get_tag_value(&tag))
            .filter(|v| !v.is_empty())
            .map(|v| String::from_utf8_lossy(v).into_owned())
            .collect();
        let mut values: Vec<String> = values.into_iter().filter(|v| v.starts_with(&value_prefix)).collect();
        truncate_to(&mut values, limit);
        values
    };
    write_response(w, &jsonp, &json_strings(&tag_values))?;
    TAGS_AUTO_COMPLETE_VALUES_DURATION.update_duration(start_nanos);
    Ok(())
}

/// Handles `/tags/autoComplete/tags`.
pub fn tags_auto_complete_tags_handler(
    storage: &Arc<dyn GraphiteStorage>,
    deadline: &Deadline,
    start_nanos: i64,
    w: &mut ResponseWriter,
    r: &mut Request,
) -> Result<()> {
    let jsonp = jsonp_arg(r)?;
    let limit = auto_complete_limit(r)?;
    let tag_prefix = r.form_value("tagPrefix").to_owned();
    let args = Args::new(r);
    let exprs = args.all("expr");
    let etfs = get_extra_tag_filters(&args).context("cannot setup tag filters")?;
    let max = limit_of(*MAX_GRAPHITE_TAG_KEYS.get());
    let labels = if exprs.is_empty() && etfs.is_empty() {
        storage.graphite_tags(&tracer(), &quote_meta(&tag_prefix), max, deadline)?
    } else {
        // Apply the `expr` filters by searching the metric names.
        let names = search_by_exprs(storage, deadline, start_nanos, etfs, &exprs, max)?;
        let mut labels = BTreeSet::new();
        for mn in &names {
            labels.insert("name".to_owned());
            labels.extend(mn.tags.iter().map(|t| String::from_utf8_lossy(&t.key).into_owned()));
        }
        let mut labels: Vec<String> = labels.into_iter().filter(|l| l.starts_with(&tag_prefix)).collect();
        truncate_to(&mut labels, limit);
        labels
    };
    write_response(w, &jsonp, &json_strings(&labels))?;
    TAGS_AUTO_COMPLETE_TAGS_DURATION.update_duration(start_nanos);
    Ok(())
}

/// Handles `/tags/findSeries`.
pub fn tags_find_series_handler(
    storage: &Arc<dyn GraphiteStorage>,
    deadline: &Deadline,
    start_nanos: i64,
    w: &mut ResponseWriter,
    r: &mut Request,
) -> Result<()> {
    let limit = get_int(r, "limit")?;
    let args = Args::new(r);
    let exprs = args.all("expr");
    if exprs.is_empty() {
        bail!("expecting at least one `expr` query arg");
    }
    let etfs = get_extra_tag_filters(&args).context("cannot setup tag filters")?;
    let names = search_by_exprs(storage, deadline, start_nanos, etfs, &exprs, max_graphite_series())?;
    let mut paths: Vec<String> = names.iter().map(get_canonical_path).collect();
    paths.sort_unstable();
    truncate_to(&mut paths, limit);
    write_response(w, "", &json_strings(&paths))?;
    TAGS_FIND_SERIES_DURATION.update_duration(start_nanos);
    Ok(())
}

/// The `metric[;tag=value]*` path with the tags sorted by key.
pub(crate) fn get_canonical_path(mn: &MetricName) -> String {
    let mut b = mn.metric_group.clone();
    let mut tags: Vec<_> = mn.tags.iter().collect();
    tags.sort_by(|a, b| a.key.cmp(&b.key));
    for tag in tags {
        b.push(b';');
        b.extend_from_slice(&tag.key);
        b.push(b'=');
        b.extend_from_slice(&tag.value);
    }
    String::from_utf8(b).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())
}

/// Handles `/tags/<tag_name>`.
pub fn tag_values_handler(
    storage: &Arc<dyn GraphiteStorage>,
    deadline: &Deadline,
    start_nanos: i64,
    tag_name: &str,
    w: &mut ResponseWriter,
    r: &mut Request,
) -> Result<()> {
    let limit = get_int(r, "limit")?;
    let filter = r.form_value("filter");
    let max = limit_of(*MAX_GRAPHITE_TAG_VALUES.get());
    let mut values = storage.graphite_tag_values(&tracer(), tag_name, filter, max, deadline)?;
    truncate_to(&mut values, limit);
    let values: Vec<String> = values.iter().map(|v| format!("{{\"count\":1,\"value\":{}}}", json_string(v))).collect();
    let partial = partial_field(storage.partial());
    let body = format!("{{\"tag\":{},{partial}\"values\":[{}]}}", json_string(tag_name), values.join(","));
    write_response(w, "", &body)?;
    TAG_VALUES_DURATION.update_duration(start_nanos);
    Ok(())
}

/// Handles `/tags`.
pub fn tags_handler(
    storage: &Arc<dyn GraphiteStorage>,
    deadline: &Deadline,
    start_nanos: i64,
    w: &mut ResponseWriter,
    r: &mut Request,
) -> Result<()> {
    let limit = get_int(r, "limit")?;
    let filter = r.form_value("filter");
    let max = limit_of(*MAX_GRAPHITE_TAG_KEYS.get());
    let mut labels = storage.graphite_tags(&tracer(), filter, max, deadline)?;
    truncate_to(&mut labels, limit);
    let labels: Vec<String> = labels.iter().map(|l| format!("{{\"tag\":{}}}", json_string(l))).collect();
    write_response(w, "", &format!("[{}]", labels.join(",")))?;
    TAGS_DURATION.update_duration(start_nanos);
    Ok(())
}

/// The query for the series matching all the `tag=value` expressions up to `now`.
pub(crate) fn get_search_query_for_exprs(
    tenants: QueryTenants,
    now: i64,
    etfs: Vec<Vec<TagFilter>>,
    exprs: &[String],
    max_metrics: usize,
) -> Result<SearchQuery> {
    let tfs = exprs
        .iter()
        .map(|e| parse_filter_expr(e))
        .collect::<Result<Vec<_>>>()
        .context("cannot parse `expr` query arg")?;
    Ok(SearchQuery::new(tenants, 0, now, join_tag_filterss(vec![tfs], etfs), max_metrics))
}

fn parse_filter_expr(s: &str) -> Result<TagFilter> {
    let Some((mut tag, value)) = s.split_once('=') else {
        return Err(anyhow!("missing tag value in filter expression {}", gofmt::quote(s)));
    };
    let is_negative = tag.ends_with('!');
    if is_negative {
        tag = &tag[..tag.len() - 1];
    }
    if tag == "name" {
        tag = "";
    }
    let (value, is_regexp) = match value.strip_prefix('~') {
        Some(re) => (format!("^(?:{re}).*"), true),
        None => (value.to_owned(), false),
    };
    Ok(TagFilter { key: tag.into(), value: value.into_bytes(), is_negative, is_regexp })
}
