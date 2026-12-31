//! The JSON and HTTP forms of the target statuses.
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::io::Write as _;
use std::sync::Arc;

use anyhow::{Context, Result, anyhow};
use esm_http::httpserver::{Request, ResponseWriter};
use esm_protocol::promrelabel::{IfExpression, ParsedConfigs};
use esm_protocol::promutil::Labels;
use esm_runtime::gofmt::format_g;
use esm_util::regexutil;
use esm_util::stringsutil::append_json_string;
use esm_util::timeutil::get_local_timezone_offset_nsecs;

use super::{CompressedLabels, TargetStatus, TargetStatusMap, dropped_targets, html, tsm_global};
use crate::flags::DROP_ORIGINAL_LABELS;
use crate::redact::redact_label_value;

/// Go's `time.RFC3339Nano` in the local time zone.
fn rfc3339_nano(msecs: i64, offset_secs: i64) -> String {
    let local = msecs.div_euclid(1000) + offset_secs;
    let (days, secs) = (local.div_euclid(86400), local.rem_euclid(86400));
    // The civil date of a day number, by Howard Hinnant's algorithm.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    let mut out = format!("{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}", secs / 3600, secs / 60 % 60, secs % 60);
    let millis = msecs.rem_euclid(1000);
    if millis > 0 {
        let _ = write!(out, ".{}", format!("{millis:03}").trim_end_matches('0'));
    }
    if offset_secs == 0 {
        out.push('Z');
    } else {
        let sign = if offset_secs < 0 { '-' } else { '+' };
        let abs = offset_secs.abs();
        let _ = write!(out, "{sign}{:02}:{:02}", abs / 3600, abs / 60 % 60);
    }
    out
}

fn write_labels_json(out: &mut String, labels: &Labels) {
    out.push('{');
    for (i, label) in labels.labels.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        let name = String::from_utf8_lossy(&label.name);
        let value = String::from_utf8_lossy(&label.value);
        append_json_string(out, &name, true);
        out.push(':');
        append_json_string(out, &redact_label_value(&name, &value), true);
    }
    out.push('}');
}

fn address(labels: Option<&Arc<CompressedLabels>>) -> &str {
    labels.map_or("", |l| &l.address)
}

impl TargetStatusMap {
    /// The `activeTargets` of `/api/v1/targets`.
    pub(crate) fn write_active_targets_json(&self, out: &mut String, scrape_pool: &str) {
        let mut statuses = self.statuses();
        // In the same order on every call.
        statuses.sort_by(|a, b| {
            address(a.sw.config().original_labels.as_ref()).cmp(address(b.sw.config().original_labels.as_ref()))
        });
        let offset_secs = get_local_timezone_offset_nsecs() / 1_000_000_000;
        out.push('[');
        let mut need_comma = false;
        for ts in &statuses {
            let cfg = ts.sw.config();
            if !scrape_pool.is_empty() && cfg.job_name_original != scrape_pool {
                continue;
            }
            if std::mem::replace(&mut need_comma, true) {
                out.push(',');
            }
            out.push_str("{\"discoveredLabels\":");
            out.push_str(&cfg.original_labels.as_ref().map_or_else(|| "{}".to_owned(), |l| l.json()));
            out.push_str(",\"labels\":");
            write_labels_json(out, &cfg.labels);
            out.push_str(",\"scrapePool\":");
            append_json_string(out, &cfg.job_name_original, true);
            out.push_str(",\"scrapeUrl\":");
            append_json_string(out, &cfg.shown_url(), true);
            out.push_str(",\"lastError\":");
            append_json_string(out, ts.err.as_deref().unwrap_or(""), true);
            let _ = write!(
                out,
                ",\"lastScrape\":\"{}\",\"lastScrapeDuration\":{},\"lastSamplesScraped\":{},\"health\":\"{}\"}}",
                rfc3339_nano(ts.scrape_time, offset_secs),
                format_g(ts.scrape_duration_msecs as f64 / 1e3),
                ts.samples_scraped,
                if ts.up { "up" } else { "down" }
            );
        }
        out.push(']');
    }
}

/// Writes `/api/v1/targets`:
/// <https://prometheus.io/docs/prometheus/latest/querying/api/#targets>.
pub fn write_api_v1_targets(w: &mut impl std::io::Write, state: &str, scrape_pool: &str) -> std::io::Result<()> {
    let state = if state.is_empty() { "any" } else { state };
    let mut out = String::from("{\"status\":\"success\",\"data\":{\"activeTargets\":");
    if state == "active" || state == "any" {
        tsm_global().write_active_targets_json(&mut out, scrape_pool);
    } else {
        out.push_str("[]");
    }
    out.push_str(",\"droppedTargets\":");
    if state == "dropped" || state == "any" {
        dropped_targets().write_json(&mut out);
    } else {
        out.push_str("[]");
    }
    out.push_str("}}");
    w.write_all(out.as_bytes())
}

#[derive(Default)]
pub(crate) struct RequestFilter {
    pub show_original_labels: bool,
    pub show_only_unhealthy: bool,
    pub endpoint_search: String,
    pub label_search: String,
    pub original_job_name: String,
}

fn request_filter(r: &mut Request) -> RequestFilter {
    let mut value = |key: &str| r.form_value(key).to_owned();
    let flag = |v: String| matches!(v.as_str(), "1" | "t" | "T" | "true" | "TRUE" | "True");
    RequestFilter {
        show_original_labels: flag(value("show_original_labels")),
        show_only_unhealthy: flag(value("show_only_unhealthy")),
        endpoint_search: value("endpoint_search").trim().to_owned(),
        label_search: value("label_search").trim().to_owned(),
        original_job_name: String::new(),
    }
}

pub(crate) struct JobTargets {
    pub job_name: String,
    pub up_count: usize,
    pub targets_total: usize,
    pub targets: Vec<TargetStatus>,
}

pub(crate) struct TargetsStatus {
    pub has_original_labels: bool,
    pub jobs: Vec<JobTargets>,
    pub empty_jobs: Vec<String>,
    pub err: Option<anyhow::Error>,
}

/// Keeps the targets matching both searches; jobs left without targets are dropped.
/// The searches see what the pages show, so they can't probe for credentials.
fn filter_targets(mut jobs: Vec<JobTargets>, endpoint: &str, labels: &str) -> Result<Vec<JobTargets>> {
    let mut retain = |matches: &dyn Fn(&TargetStatus) -> bool| {
        jobs.retain_mut(|job| {
            job.targets.retain(matches);
            !job.targets.is_empty()
        });
    };
    if !endpoint.is_empty() {
        let finder = regexutil::compile(endpoint)
            .map_err(|e| anyhow!("{e}"))
            .with_context(|| format!("cannot parse {endpoint}"))?;
        retain(&|ts| finder.is_match(ts.sw.config().shown_url().as_ref()));
    }
    if !labels.is_empty() {
        let ie = IfExpression::parse(labels).with_context(|| format!("cannot parse {labels}"))?;
        retain(&|ts| {
            let mut shown = ts.sw.config().labels.clone();
            for l in &mut shown.labels {
                let name = String::from_utf8_lossy(&l.name);
                if let Ok(value) = std::str::from_utf8(&l.value)
                    && let Cow::Owned(v) = redact_label_value(&name, value)
                {
                    l.value = v.into_bytes().into();
                }
            }
            ie.matches(&shown.labels)
        });
    }
    Ok(jobs)
}

impl TargetStatusMap {
    pub(crate) fn targets_status(&self, filter: &RequestFilter) -> TargetsStatus {
        let mut by_job: BTreeMap<String, Vec<TargetStatus>> = BTreeMap::new();
        for ts in self.statuses() {
            let job = &ts.sw.config().job_name_original;
            if filter.original_job_name.is_empty() || *job == filter.original_job_name {
                by_job.entry(job.clone()).or_default().push(ts);
            }
        }
        let mut empty_jobs: BTreeSet<String> = self.job_names().into_iter().collect();
        let mut jobs = Vec::new();
        for (job_name, mut targets) in by_job {
            targets.sort_by(|a, b| a.sw.config().scrape_url.cmp(&b.sw.config().scrape_url));
            let targets_total = targets.len();
            let up_count = targets.iter().filter(|t| t.up).count();
            if filter.show_only_unhealthy {
                targets.retain(|t| !t.up);
                if targets.is_empty() {
                    continue;
                }
            }
            empty_jobs.remove(&job_name);
            jobs.push(JobTargets { job_name, up_count, targets_total, targets });
        }
        let (jobs, err) = match filter_targets(jobs, &filter.endpoint_search, &filter.label_search) {
            Ok(jobs) => (jobs, None),
            Err(e) => (Vec::new(), Some(e)),
        };
        // Empty jobs aren't shown if the targets are filtered.
        let filtered =
            !filter.endpoint_search.is_empty() || !filter.label_search.is_empty() || filter.show_only_unhealthy;
        TargetsStatus {
            has_original_labels: !*DROP_ORIGINAL_LABELS.get(),
            jobs,
            empty_jobs: if filtered { Vec::new() } else { empty_jobs.into_iter().collect() },
            err,
        }
    }
}

/// Serves `/targets` as HTML, or as text for clients which don't accept HTML.
pub fn write_human_readable_targets_status(w: &mut ResponseWriter, r: &mut Request) -> std::io::Result<()> {
    let filter = request_filter(r);
    let tsr = tsm_global().targets_status(&filter);
    let html = r.header("Accept").contains("text/html");
    let (content_type, body) = if html {
        ("text/html; charset=utf-8", html::targets_response(&tsr, &filter))
    } else {
        ("text/plain; charset=utf-8", html::targets_response_plain(&tsr, &filter))
    };
    w.set_header("Content-Type", content_type);
    w.write_all(body.as_bytes())
}

/// Serves `/service-discovery`.
pub fn write_service_discovery(w: &mut ResponseWriter, r: &mut Request) -> std::io::Result<()> {
    let filter = request_filter(r);
    let tsr = tsm_global().targets_status(&filter);
    w.set_header("Content-Type", "text/html; charset=utf-8");
    w.write_all(html::service_discovery_response(&tsr, &filter).as_bytes())
}

/// Serves `/target_response?id=<id>` with the response the target gives to the scraper.
pub fn write_target_response(w: &mut ResponseWriter, r: &mut Request) -> Result<()> {
    let id = r.form_value("id").to_owned();
    let sw = tsm_global()
        .find(|sw| sw.config().original_labels.as_ref().is_some_and(|l| l.target_id == id))
        .ok_or_else(|| anyhow!("cannot find target for id={id}"))?;
    let data = sw.get_target_response().with_context(|| format!("cannot fetch response from id={id}"))?;
    w.set_header("Content-Type", "text/plain; charset=utf-8");
    // The target controls these bytes: a browser must not take them for a page.
    w.set_header("X-Content-Type-Options", "nosniff");
    w.write_all(&data)?;
    Ok(())
}

/// The metric relabeling rules and the target labels of an active target.
pub(crate) fn get_metric_relabel_context_by_target_id(id: &str) -> Option<(Arc<ParsedConfigs>, String)> {
    let sw = tsm_global().find(|sw| sw.config().original_labels.as_ref().is_some_and(|l| l.target_id == id))?;
    let cfg = sw.config();
    Some((Arc::clone(&cfg.metric_relabel_configs), cfg.shown_labels()))
}

/// The target relabeling rules and the original labels of an active or dropped target.
pub(crate) fn get_target_relabel_context_by_target_id(id: &str) -> Option<(Arc<ParsedConfigs>, Arc<CompressedLabels>)> {
    let active = tsm_global().find(|sw| sw.config().original_labels.as_ref().is_some_and(|l| l.target_id == id));
    if let Some(sw) = active {
        let cfg = sw.config();
        return Some((Arc::clone(&cfg.relabel_configs), Arc::clone(cfg.original_labels.as_ref()?)));
    }
    dropped_targets().find(id).map(|t| (t.relabel_configs, t.original_labels))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_time_like_go() {
        assert_eq!(rfc3339_nano(0, 0), "1970-01-01T00:00:00Z");
        assert_eq!(rfc3339_nano(1_709_251_199_120, 3600), "2024-03-01T00:59:59.12+01:00");
        assert_eq!(rfc3339_nano(951_782_400_005, -5400), "2000-02-28T22:30:00.005-01:30");
    }
}
