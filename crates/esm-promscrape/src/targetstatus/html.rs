//! `targetstatus.qtpl`: the `/targets` and `/service-discovery` pages. The literals are
//! those of the generated Go code.
use std::collections::BTreeMap;
use std::fmt::Write;

use esm_http::htmlcomponents::{common_header, error_notification, navbar};
use esm_http::url::query_escape;
use esm_protocol::promutil::Labels;
use esm_util::stringsutil::json_string;

use super::dropped::{DropReason, DroppedTarget};
use super::handlers::{JobTargets, RequestFilter, TargetsStatus};
use super::{CompressedLabels, dropped_targets, size_string};
use crate::flags::{CLUSTER_MEMBER_URL_TEMPLATE, MAX_DROPPED_TARGETS};
use crate::redact::redact_label_value;

/// quicktemplate's HTML escaping.
pub(crate) fn esc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            '&' => out.push_str("&amp;"),
            c => out.push(c),
        }
    }
    out
}

/// Whether `url` may be an `href`: `javascript:` and the like run scripts when clicked, and
/// the scheme of a target comes from its labels.
pub(crate) fn is_web_url(url: &str) -> bool {
    let has_prefix = |p: &str| url.get(..p.len()).is_some_and(|s| s.eq_ignore_ascii_case(p));
    has_prefix("http://") || has_prefix("https://")
}

/// Writes `url` as a link which opens in a new tab, or as text if it isn't a web URL.
pub(crate) fn target_link(o: &mut String, url: &str) {
    let shown = esc(url);
    if is_web_url(url) {
        let _ = write!(o, r#"<a href="{shown}" target="_blank" rel="noopener noreferrer">{shown}</a>"#);
    } else {
        o.push_str(&shown);
    }
}

pub(crate) fn targets_response_plain(tsr: &TargetsStatus, filter: &RequestFilter) -> String {
    let mut o = String::new();
    if let Some(err) = &tsr.err {
        return format!("{err:#}");
    }
    for job in &tsr.jobs {
        let _ = writeln!(o, "job={} ({}/{} up)", job.job_name, job.up_count, job.targets_total);
        for ts in &job.targets {
            let cfg = ts.sw.config();
            let _ = write!(
                o,
                "\tstate={}, endpoint={}, labels={}, ",
                if ts.up { "up" } else { "down" },
                cfg.shown_url(),
                cfg.shown_labels()
            );
            if filter.show_original_labels {
                let original = cfg.original_labels.as_ref().map_or_else(String::new, |l| l.labels_string());
                let _ = write!(o, "originalLabels={original}, ");
            }
            let _ = writeln!(
                o,
                "scrapes_total={}, scrapes_failed={}, last_scrape={}, scrape_duration={}ms, \
                 scrape_response_size={}, samples_scraped={}, error={}",
                ts.scrapes_total,
                ts.scrapes_failed,
                ts.duration_from_last_scrape(),
                ts.scrape_duration_msecs,
                ts.size_from_last_scrape(),
                ts.samples_scraped,
                ts.err.as_deref().unwrap_or("")
            );
        }
    }
    for job in &tsr.empty_jobs {
        let _ = writeln!(o, "job={job} (0/0 up)");
    }
    o
}

fn page(title: &str, active_tab: Tab, tsr: &TargetsStatus, filter: &RequestFilter) -> String {
    let mut o = String::from(r#"<!DOCTYPE html><html lang="en"><head>"#);
    common_header(&mut o);
    let _ = write!(o, "<title>{title}</title></head><body>");
    navbar(&mut o);
    o.push_str(r#"<div class="container-fluid">"#);
    if let Some(err) = &tsr.err {
        error_notification(&mut o, &format!("{err:#}"));
    }
    let _ = write!(o, r#"<div class="row"><main class="col-12"><h1>{title}</h1><hr />"#);
    filters_form(&mut o, filter);
    o.push_str("<hr />");
    targets_tabs(&mut o, tsr, filter, active_tab);
    o.push_str("</main></div></div></body></html>");
    o
}

pub(crate) fn targets_response(tsr: &TargetsStatus, filter: &RequestFilter) -> String {
    page("Active Targets", Tab::Scrape, tsr, filter)
}

pub(crate) fn service_discovery_response(tsr: &TargetsStatus, filter: &RequestFilter) -> String {
    page("Discovered Targets", Tab::Discovered, tsr, filter)
}

fn query_args(filter: &RequestFilter, only_unhealthy: Option<bool>) -> String {
    let unhealthy = only_unhealthy.unwrap_or(filter.show_only_unhealthy);
    let args = BTreeMap::from([
        ("endpoint_search", filter.endpoint_search.clone()),
        ("label_search", filter.label_search.clone()),
        ("show_only_unhealthy", unhealthy.to_string()),
    ]);
    let encoded: Vec<String> = args.iter().map(|(k, v)| format!("{k}={}", query_escape(v))).collect();
    esc(&encoded.join("&"))
}

fn filters_form(o: &mut String, filter: &RequestFilter) {
    let unhealthy = filter.show_only_unhealthy;
    let all_class = if unhealthy { "btn-success" } else { "btn-secondary" };
    let unhealthy_class = if unhealthy { "btn-secondary" } else { "btn-danger" };
    let _ = write!(
        o,
        r#"<div class="row g-3 align-items-center mb-3"><div class="col-auto"><button id="all-btn" type="button" class="btn {all_class}"onclick="location.href='?{}'">All</button></div><div class="col-auto"><button id="unhealthy-btn" type="button" class="btn {unhealthy_class}"onclick="location.href='?{}'">Unhealthy</button></div>"#,
        query_args(filter, Some(false)),
        query_args(filter, Some(true))
    );
    o.push_str(r#"<div class="col-auto"><button type="button" class="btn btn-primary" onclick="document.querySelectorAll('.scrape-job').forEach((el) => { el.style.display = 'none'; })">Collapse all</button></div><div class="col-auto"><button type="button" class="btn btn-secondary" onclick="document.querySelectorAll('.scrape-job').forEach((el) => { el.style.display = 'block'; })">Expand all</button></div><div class="col-auto"><button type="button" class="btn btn-success" onclick="document.getElementById('filters').style.display='block'">Filter targets</button></div></div><div id="filters""#);
    if filter.endpoint_search.is_empty() && filter.label_search.is_empty() {
        o.push_str(r#"style="display:none""#);
    }
    o.push_str(r#"><form class="form-horizontal"><div class="form-group mb-3"><label for="endpoint_search" class="col-sm-10 control-label">Endpoint filter (<a target="_blank" href="https://github.com/google/re2/wiki/Syntax">Regexp</a> is accepted)</label><div class="col-sm-10"><input type="text" id="endpoint_search" name="endpoint_search"placeholder="For example, 127.0.0.1" class="form-control" value=""#);
    o.push_str(&esc(&filter.endpoint_search));
    o.push_str(r#""/></div></div><div class="form-group mb-3"><label for="label_search" class="col-sm-10 control-label">Labels filter (<a target="_blank" href="https://prometheus.io/docs/prometheus/latest/querying/basics/#time-series-selectors">Arbitrary time series selectors</a> are accepted)</label><div class="col-sm-10"><input type="text" id="label_search" name="label_search"placeholder="For example, {instance=~'.+:9100'}" class="form-control" value=""#);
    o.push_str(&esc(&filter.label_search));
    let _ = write!(
        o,
        r#""/></div></div><input type="hidden" name="show_only_unhealthy" value="{unhealthy}"/><input type="hidden" name="show_original_labels" value="{}"/>"#,
        filter.show_original_labels
    );
    o.push_str(r#"<button type="submit" class="btn btn-success mb-3">Submit</button><button type="button" class="btn btn-danger mb-3" onclick="location.href='?'">Clear target filters</button></form></div>"#);
}

#[derive(Clone, Copy, PartialEq)]
enum Tab {
    Scrape,
    Discovered,
}

fn targets_tabs(o: &mut String, tsr: &TargetsStatus, filter: &RequestFilter, active: Tab) {
    let class = |tab: Tab| if tab == active { " active" } else { "" };
    let args = query_args(filter, None);
    let _ = write!(
        o,
        r#"<ul class="nav nav-tabs" id="myTab" role="tablist"><li class="nav-item" role="presentation"><button class="nav-link{}" type="button" role="tab"onclick="location.href='targets?{args}'">Active targets</button></li><li class="nav-item" role="presentation"><button class="nav-link{}" type="button" role="tab"onclick="location.href='service-discovery?{args}'">Discovered targets</button></li></ul><div class="tab-content"><div class="tab-pane active" role="tabpanel">"#,
        class(Tab::Scrape),
        class(Tab::Discovered)
    );
    match active {
        Tab::Scrape => scrape_targets(o, tsr),
        Tab::Discovered => discovered_targets(o, tsr),
    }
    o.push_str("</div></div>");
}

fn scrape_targets(o: &mut String, tsr: &TargetsStatus) {
    if !tsr.has_original_labels {
        o.push_str(r#"<div class="alert alert-warning" role="alert">Some debugging information is not available, set <b>-promscrape.dropOriginalLabels=false</b> command-line flag to enable it</div>"#);
    }
    o.push_str(r#"<div class="row mt-4"><div class="col-12">"#);
    for (i, job) in tsr.jobs.iter().enumerate() {
        scrape_job_targets(o, i, job, tsr.has_original_labels);
    }
    for (i, job_name) in tsr.empty_jobs.iter().enumerate() {
        let job = JobTargets { job_name: job_name.clone(), up_count: 0, targets_total: 0, targets: Vec::new() };
        scrape_job_targets(o, i + tsr.jobs.len(), &job, tsr.has_original_labels);
    }
    o.push_str("</div></div>");
}

fn scrape_job_targets(o: &mut String, num: usize, job: &JobTargets, has_original_labels: bool) {
    let _ = write!(
        o,
        r#"<div class="row mb-4"><div class="col-12"><h4><span class="me-2">{} ({}/{} up)</span>"#,
        esc(&job.job_name),
        job.up_count,
        job.targets_total
    );
    show_hide_buttons(o, num);
    let _ = write!(o, r#"</h4><div id="scrape-job-{num}" class="scrape-job table-responsive">"#);
    o.push_str(r#"<table class="table table-striped table-hover table-bordered table-sm"><thead><tr><th scope="col">Endpoint</th><th scope="col">State</th><th scope="col" title="target labels">Labels</th><th scope="col" title="debug relabeling">Debug relabeling</th><th scope="col" title="total scrapes">Scrapes</th><th scope="col" title="total scrape errors">Errors</th><th scope="col" title="the time of the last scrape">Last Scrape</th><th scope="col" title="the duration of the last scrape">Duration</th><th scope="col" title="the size of the last scrape">Last Scrape Size</th><th scope="col" title="the number of metrics scraped during the last scrape">Samples</th><th scope="col" title="error from the last scrape (if any)">Last error</th></tr></thead><tbody>"#);
    for ts in &job.targets {
        let cfg = ts.sw.config();
        let original = cfg.original_labels.as_deref();
        let id = original.map_or("", |l| &l.target_id);
        o.push_str("<tr");
        if !ts.up {
            o.push_str(r#" class="alert alert-danger" role="alert""#);
        }
        o.push_str(r#"><td class="endpoint">"#);
        target_link(o, &cfg.shown_url());
        if has_original_labels {
            let _ = write!(
                o,
                r#" (<a href="target_response?id={id}" target="_blank"title="click to fetch target response on behalf of the scraper">response</a>)"#
            );
        } else {
            o.push_str(" (N/A)");
        }
        o.push_str("</td><td>");
        o.push_str(if ts.up {
            r#"<span class="badge bg-success">UP</span>"#
        } else {
            r#"<span class="badge bg-danger">DOWN</span>"#
        });
        o.push_str(r#"</td><td class="labels"><div"#);
        if has_original_labels {
            let _ = write!(
                o,
                r#" title="click to show original labels"onclick="document.getElementById('original-labels-{id}').style.display='block'""#
            );
        }
        o.push('>');
        format_labels(o, &cfg.labels);
        o.push_str("</div>");
        if has_original_labels {
            let _ = write!(o, r#"<div style="display:none" id="original-labels-{id}">"#);
            format_labels(o, &original_labels(original));
            o.push_str("</div>");
        }
        o.push_str("</td><td>");
        if has_original_labels {
            let _ = write!(
                o,
                r#"<a href="target-relabel-debug?id={id}" target="_blank">target</a> <a href="metric-relabel-debug?id={id}" target="_blank">metrics</a>"#
            );
        } else {
            o.push_str("N/A");
        }
        let _ = write!(
            o,
            "</td><td>{}</td><td>{}</td><td>{}</td><td>{}ms</td><td>{}</td><td>{}</td><td>{}</td></tr>",
            ts.scrapes_total,
            ts.scrapes_failed,
            ts.duration_from_last_scrape(),
            ts.scrape_duration_msecs,
            size_string(ts.scrape_response_size),
            ts.samples_scraped,
            esc(ts.err.as_deref().unwrap_or(""))
        );
    }
    o.push_str("</tbody></table></div></div></div>");
}

fn original_labels(l: Option<&CompressedLabels>) -> Labels<'static> {
    l.map_or_else(Labels::default, CompressedLabels::labels)
}

struct DiscoveredTarget<'a> {
    up: bool,
    original_labels: Option<&'a CompressedLabels>,
    labels: Option<&'a Labels<'static>>,
    dropped: Option<(DropReason, &'a [i64])>,
}

#[derive(Default)]
struct DiscoveredJob<'a> {
    targets: Vec<DiscoveredTarget<'a>>,
    active: usize,
    dropped: usize,
}

fn by_job<'a>(tsr: &'a TargetsStatus, dropped: &'a [DroppedTarget]) -> BTreeMap<&'a str, DiscoveredJob<'a>> {
    let mut jobs: BTreeMap<&str, DiscoveredJob> = BTreeMap::new();
    for job in &tsr.jobs {
        for ts in &job.targets {
            let cfg = ts.sw.config();
            let j = jobs.entry(&job.job_name).or_default();
            j.active += 1;
            j.targets.push(DiscoveredTarget {
                up: ts.up,
                original_labels: cfg.original_labels.as_deref(),
                labels: Some(&cfg.labels),
                dropped: None,
            });
        }
    }
    for t in dropped {
        let j = jobs.entry(&t.original_labels.job).or_default();
        j.dropped += 1;
        j.targets.push(DiscoveredTarget {
            up: false,
            original_labels: Some(&t.original_labels),
            labels: None,
            dropped: Some((t.drop_reason, &t.cluster_member_nums)),
        });
    }
    jobs
}

fn discovered_targets(o: &mut String, tsr: &TargetsStatus) {
    if !tsr.has_original_labels {
        o.push_str(r#"<div class="alert alert-warning" role="alert">Discovered targets are unavailable, set <b>-promscrape.dropOriginalLabels=false</b> command-line flag to enable it</div>"#);
        return;
    }
    incomplete_list_warning(o, dropped_targets().total_targets(), *MAX_DROPPED_TARGETS.get());
    let dropped = dropped_targets().list();
    o.push_str(r#"<div class="row mt-4"><div class="col-12">"#);
    for (i, (name, job)) in by_job(tsr, &dropped).iter().enumerate() {
        discovered_job_targets(o, i, name, job);
    }
    o.push_str("</div></div>");
}

pub(super) fn incomplete_list_warning(o: &mut String, total: usize, max: i64) {
    if total as i64 > max {
        let _ = write!(
            o,
            r#"<div class="alert alert-warning" role="alert">Dropped targets' list below is incomplete, because the number of dropped targets exceeds <b>-promscrape.maxDroppedTargets={max}</b>.<br/>If you want to see the full list of dropped targets, then increase <b>-promscrape.maxDroppedTargets</b> command-line flag value to at least <b>{total}</b>.<br/>Note that this may increase memory usage.</div>"#
        );
    }
}

fn discovered_job_targets(o: &mut String, num: usize, name: &str, job: &DiscoveredJob) {
    let _ = write!(
        o,
        r#"<h4><span class="me-2">{} ({}/{} active)</span>"#,
        esc(name),
        job.active,
        job.active + job.dropped
    );
    show_hide_buttons(o, num);
    let _ = write!(o, r#"</h4><div id="scrape-job-{num}" class="scrape-job table-responsive">"#);
    o.push_str(r#"<table class="table table-striped table-hover table-bordered table-sm"><thead><tr><th scope="col" style="width: 5%">Status</th><th scope="col" style="width: 60%">Discovered Labels</th><th scope="col" style="width: 30%">Target Labels</th><th scope="col" stile="width: 5%">Debug relabeling</a></tr></thead><tbody>"#);
    for t in &job.targets {
        let has_labels = t.labels.is_some_and(|l| !l.is_empty());
        o.push_str("<tr");
        if !t.up {
            o.push_str(r#" role="alert" "#);
            o.push_str(if has_labels { r#"class="alert alert-danger""# } else { r#"class="alert alert-warning""# });
        }
        o.push_str("><td>");
        if t.up {
            o.push_str(r#"<span class="badge bg-success">UP</span>"#);
        } else if has_labels {
            o.push_str(r#"<span class="badge bg-danger">DOWN</span>"#);
        } else {
            let (reason, member_nums) = t.dropped.map_or(("", &[][..]), |(r, n)| (r.as_str(), n));
            let _ = write!(o, r#"<span class="badge bg-warning">DROPPED ({reason})</span>"#);
            exists_at(o, member_nums, CLUSTER_MEMBER_URL_TEMPLATE.get());
        }
        o.push_str(r#"</td><td class="labels">"#);
        format_labels(o, &original_labels(t.original_labels));
        o.push_str(r#"</td><td class="labels">"#);
        format_labels(o, t.labels.unwrap_or(&Labels::default()));
        let id = t.original_labels.map_or("", |l| &l.target_id);
        let _ = write!(o, r#"</td><td><a href="target-relabel-debug?id={id}" target="_blank">debug</a></td></tr>"#);
    }
    o.push_str("</tbody></table></div>");
}

/// Whether `url` leads to a path on this server. A `:` in the first segment would make it a
/// scheme, two slashes of either kind a host, and browsers drop tabs and newlines first.
fn is_local_path(url: &str) -> bool {
    let first_segment = url.split(['/', '?', '#']).next().unwrap_or("");
    let other_host = url.starts_with("//") || url.starts_with("/\\") || url.starts_with('\\');
    let trimmed = url.trim_matches(' ').len() == url.len();
    !url.is_empty() && !first_segment.contains(':') && !other_host && trimmed && !url.contains(char::is_control)
}

pub(super) fn exists_at(o: &mut String, member_nums: &[i64], template: &str) {
    if member_nums.is_empty() {
        return;
    }
    o.push_str(r#"<br/><span title="The target exists at esmagent instances with the given -promscrape.cluster.memberNum values">exists at "#);
    for (i, n) in member_nums.iter().enumerate() {
        let url = template.replace("%d", &n.to_string());
        let url = crate::redact::redact_url(&url);
        if is_web_url(&url) || is_local_path(&url) {
            let _ = write!(o, r#"<a href="{}" target="_blank" rel="noopener noreferrer">shard-{n}</a>"#, esc(&url));
        } else {
            let _ = write!(o, "shard-{n}");
        }
        if i + 1 < member_nums.len() {
            o.push_str(", ");
        }
    }
}

fn show_hide_buttons(o: &mut String, num: usize) {
    let _ = write!(
        o,
        r#"<button type="button" class="btn btn-primary btn-sm me-1"onclick="document.getElementById('scrape-job-{num}').style.display='none'">collapse</button><button type="button" class="btn btn-secondary btn-sm me-1"onclick="document.getElementById('scrape-job-{num}').style.display='block'">expand</button>"#
    );
}

fn format_labels(o: &mut String, labels: &Labels) {
    o.push('{');
    for (i, label) in labels.labels.iter().enumerate() {
        if i > 0 {
            o.push_str(", ");
        }
        let name = String::from_utf8_lossy(&label.name);
        let value = String::from_utf8_lossy(&label.value);
        let _ = write!(o, "{}={}", esc(&name), esc(&json_string(&redact_label_value(&name, &value))));
    }
    o.push('}');
}
