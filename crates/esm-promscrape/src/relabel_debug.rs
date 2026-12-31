//! `/target-relabel-debug` and `/metric-relabel-debug`.
mod html;

use std::io::Write;

use esm_http::httpserver::{Request, ResponseWriter, enable_cors};
use esm_protocol::promrelabel;
use esm_protocol::promutil::Labels;

use crate::redact::redact_url;
use crate::targetstatus::{get_metric_relabel_context_by_target_id, get_target_relabel_context_by_target_id};
use crate::yamlconv::mask_relabel_text;

/// The text of the rule editor: the scrape rules followed by the remote write ones.
fn compose_relabel_configs(scrape: &str, rw_global: &str, rw_url: &str, rw_url_idx: usize) -> String {
    let mut out = String::new();
    if !scrape.is_empty() {
        out = format!("# -promscrape.config .scrape_configs[].metric_relabel_configs\n{}\n", scrape.trim());
    }
    if !rw_global.is_empty() {
        out.push_str(&format!("\n# -remoteWrite.relabelConfig\n{}\n", rw_global.trim()));
    }
    if !rw_url.is_empty() {
        out.push_str(&format!("\n# -remoteWrite.urlRelabelConfig=remote-write-url-{rw_url_idx}\n{}\n", rw_url.trim()));
    }
    out
}

/// Serves `/metric-relabel-debug`. The remote write rules are empty on a single node.
pub fn write_metric_relabel_debug(
    w: &mut ResponseWriter,
    r: &mut Request,
    rw_global_relabel_configs: &str,
    rw_url_relabel_configs: &[String],
) -> std::io::Result<()> {
    let mut value = |key: &str| r.form_value(key).to_owned();
    let mut target_id = value("id");
    let mut metric = value("metric");
    let mut relabel_configs = value("relabel_configs");
    // Set when another URL is picked in the dropdown, which reloads everything.
    let reload = !value("reload_url_relabel_configs").is_empty();
    let rw_url_idx = value("url_relabel_configs_index");
    let format = value("format");
    let mut err = None;
    // The URLs can be chosen only if one of them has rules.
    let url_count = match rw_url_relabel_configs.iter().any(|c| !c.is_empty()) {
        true => rw_url_relabel_configs.len(),
        false => 0,
    };
    let mut url_index = rw_url_idx.parse::<usize>().ok().filter(|&i| i < rw_url_relabel_configs.len()).unwrap_or(0);

    if (metric.is_empty() && relabel_configs.is_empty()) || reload {
        let mut scrape_rules = String::new();
        if !target_id.is_empty() {
            match get_metric_relabel_context_by_target_id(&target_id) {
                Some((pcs, labels)) => {
                    scrape_rules = mask_relabel_text(pcs.to_string());
                    metric = format!("up{labels}");
                }
                None => {
                    err = Some(format!("cannot find target for id={target_id}"));
                    target_id.clear();
                }
            }
        }
        // An invalid index falls back to the first URL.
        let rw_url = rw_url_relabel_configs.get(url_index).map_or("", String::as_str);
        relabel_configs = compose_relabel_configs(&scrape_rules, rw_global_relabel_configs, rw_url, url_index);
    }

    url_index = url_index.min(url_count.saturating_sub(1));
    let page = html::Page {
        is_target_relabel: false,
        target_id: &target_id,
        target_url: "",
        metric: &metric,
        relabel_configs: &relabel_configs,
        url_count,
        url_index,
    };
    respond(w, r, &format, page, err.as_deref())
}

/// Serves `/target-relabel-debug`.
pub fn write_target_relabel_debug(w: &mut ResponseWriter, r: &mut Request) -> std::io::Result<()> {
    let mut value = |key: &str| r.form_value(key).to_owned();
    let mut target_id = value("id");
    let mut metric = value("metric");
    let mut relabel_configs = value("relabel_configs");
    let format = value("format");
    let mut err = None;

    if metric.is_empty() && relabel_configs.is_empty() && !target_id.is_empty() {
        match get_target_relabel_context_by_target_id(&target_id) {
            Some((pcs, labels)) => {
                metric = labels.labels_string();
                let rules = mask_relabel_text(pcs.to_string());
                relabel_configs = format!("# -promscrape.config .scrape_configs[].relabel_configs\n{rules}");
            }
            None => {
                err = Some(format!("cannot find target for id={target_id}"));
                target_id.clear();
            }
        }
    }
    let target_url = if err.is_none() { target_url(&metric, &relabel_configs) } else { String::new() };
    let page = html::Page {
        is_target_relabel: true,
        target_id: &target_id,
        target_url: &target_url,
        metric: &metric,
        relabel_configs: &relabel_configs,
        url_count: 0,
        url_index: 0,
    };
    respond(w, r, &format, page, err.as_deref())
}

fn respond(
    w: &mut ResponseWriter,
    r: &Request,
    format: &str,
    page: html::Page,
    err: Option<&str>,
) -> std::io::Result<()> {
    let body = if format == "json" {
        enable_cors(w, r);
        w.set_header("Content-Type", "application/json");
        debug_json(&page, err)
    } else {
        w.set_header("Content-Type", "text/html; charset=utf-8");
        debug_html(page, err)
    };
    w.write_all(body.as_bytes())
}

fn debug_json(page: &html::Page, err: Option<&str>) -> String {
    let mut out = String::new();
    if page.is_target_relabel {
        promrelabel::write_target_relabel_debug(&mut out, page.metric, page.relabel_configs, err);
    } else {
        promrelabel::write_metric_relabel_debug(&mut out, page.metric, page.relabel_configs, err);
    }
    out
}

fn debug_html(page: html::Page, err: Option<&str>) -> String {
    let debug = serde_json::from_str(&debug_json(&page, err)).unwrap_or_default();
    // The editor shows the series as it was understood, unless there was an earlier error.
    let metric = if page.metric.is_empty() { "{}" } else { page.metric };
    let metric = if err.is_some() { metric.to_owned() } else { normalized(metric) };
    let mut out = String::new();
    html::render(&mut out, &html::Page { metric: &metric, ..page }, &debug);
    out
}

/// `normalizeInputLabels`, whose errors `esm_protocol` reports.
fn normalized(metric: &str) -> String {
    let metric = metric.trim();
    let open = metric.contains('{');
    match () {
        () if metric.contains('\n') => metric.to_owned(),
        () if open != metric.contains('}') => String::new(),
        () if !open && metric.contains('=') => format!("{{{metric}}}"),
        () => metric.to_owned(),
    }
}

/// The URL which the target relabeling of `metric` leads to, without credentials; empty if
/// the input is invalid.
fn target_url(metric: &str, relabel_configs: &str) -> String {
    let metric = normalized(if metric.is_empty() { "{}" } else { metric });
    let (Ok(mut labels), Ok(pcs)) =
        (Labels::from_string(&metric), promrelabel::parse_relabel_configs_data(relabel_configs.as_bytes()))
    else {
        return String::new();
    };
    pcs.apply(&mut labels.labels, 0);
    redact_url(&promrelabel::get_scrape_url(&labels, &Default::default()).0).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page<'a>(is_target_relabel: bool, target_id: &'a str, metric: &'a str, rules: &'a str) -> html::Page<'a> {
        html::Page {
            is_target_relabel,
            target_id,
            target_url: "",
            metric,
            relabel_configs: rules,
            url_count: 0,
            url_index: 0,
        }
    }

    /// Go's page with the markup which differs for security: the reset button is a plain
    /// link, and the link to the target URL has `rel`.
    fn hardened(go: &str, target_url: Option<&str>) -> String {
        let button = r#"<button type="button" onclick="location.href='?id=00ff'" class="btn btn-secondary m-1">Reset All</button>"#;
        assert!(go.contains(button));
        let mut want = go.replace(button, r#"<a href="?id=00ff" class="btn btn-secondary m-1">Reset All</a>"#);
        if let Some(url) = target_url {
            let link = format!(r#"<a href="{url}" target="_blank">"#);
            assert!(want.contains(&link));
            want = want.replace(&link, &format!(r#"<a href="{url}" target="_blank" rel="noopener noreferrer">"#));
        }
        want
    }

    /// The expected pages are the output of Go's `lib/promrelabel`.
    #[test]
    fn html_pages_match_go() {
        let rules = "# -promscrape.config <'\">\n- target_label: env\n  replacement: \"p&q\"\n- action: labeldrop\n  regex: drop_me\n";
        let metric = r#"{__address__="h:1",__scheme__="http",__metrics_path__="/metrics",job="a",drop_me="x"}"#;
        let url = target_url(metric, rules);
        let got = debug_html(html::Page { target_url: &url, ..page(true, "00ff", metric, rules) }, None);
        assert_eq!(got, hardened(include_str!("../testdata/relabel_debug/target.html"), Some(&url)));

        let metric = r#"up{job="a\"b",__tmp="1"}"#;
        let rules = "- target_label: __name__\n  replacement: down\n";
        let got = debug_html(html::Page { url_count: 2, url_index: 1, ..page(false, "00ff", metric, rules) }, None);
        assert_eq!(got, hardened(include_str!("../testdata/relabel_debug/metric.html"), None));

        let got = debug_html(page(true, "", "", ""), Some("cannot find target for id=<x>"));
        assert_eq!(got, include_str!("../testdata/relabel_debug/error.html"));
    }

    const HOSTILE: [&str; 3] = ["');alert(1)//", "\"><script>alert(1)</script>", "x&y=#\\';alert(1)//"];

    #[test]
    fn hostile_target_ids_stay_out_of_scripts_and_markup() {
        for id in HOSTILE {
            let got = debug_html(page(true, id, "up", ""), None);
            assert!(!got.contains("location.href"), "{got}");
            assert!(!got.contains("');alert") && !got.contains("\"><script>alert"), "{got}");
            let encoded = esm_http::url::query_escape(id);
            assert!(got.contains(&format!("href=\"target-relabel-debug?id={encoded}\"")), "{got}");
            assert!(got.contains(&format!("<a href=\"?id={encoded}\"")), "{got}");
            let url = "http://h/metrics";
            let got = debug_html(html::Page { target_url: url, ..page(true, id, "up", "") }, None);
            assert!(got.contains(&format!("href=\"target_response?id={encoded}\"")), "{got}");
        }
    }

    #[test]
    fn hostile_labels_and_errors_are_escaped() {
        for value in HOSTILE {
            let metric = format!("up{{a=\"{}\"}}", value.replace('\\', "\\\\").replace('"', "\\\""));
            let rules = "- target_label: b\n  replacement: c\n";
            for target in [false, true] {
                let got = debug_html(page(target, "", &metric, rules), None);
                assert!(!got.contains("<script>alert") && !got.contains("');alert"), "{got}");
                // The value got into the labels, escaped. The editor above holds it too.
                let (_, steps) = got.split_once("<b>Original labels:</b>").expect("no steps");
                // Go quotes the values as JSON, so `<` shows as `\u003c`.
                let escaped = if value.contains('<') { "\\u003cscript&gt;alert" } else { ";alert(1)//" };
                assert!(steps.contains(escaped), "{steps}");
                let got = debug_html(page(target, "", value, value), Some(value));
                assert!(!got.contains("<script>alert") && !got.contains("');alert"), "{got}");
            }
        }
    }

    #[test]
    fn only_http_target_urls_are_links() {
        for url in ["http://h/metrics", "HTTPS://h/metrics"] {
            let got = debug_html(
                html::Page { target_url: url, ..page(true, "", "up", "- target_label: a\n  replacement: b\n") },
                None,
            );
            assert!(
                got.contains(&format!("<a href=\"{url}\" target=\"_blank\" rel=\"noopener noreferrer\">")),
                "{got}"
            );
        }
        for url in ["javascript://%0aalert(1)", "data:text/html,x", "vbscript://x"] {
            let got = debug_html(
                html::Page { target_url: url, ..page(true, "", "up", "- target_label: a\n  replacement: b\n") },
                None,
            );
            assert!(
                !got.contains("href=\"javascript") && !got.contains("href=\"data:") && !got.contains("href=\"vbscript"),
                "{got}"
            );
            assert!(got.contains(&format!("<b>Target URL:</b> {url}")), "{got}");
        }
    }

    #[test]
    fn composes_rules() {
        assert_eq!(compose_relabel_configs("", "", "", 0), "");
        assert_eq!(
            compose_relabel_configs("- a\n", "- b", "- c ", 1),
            "# -promscrape.config .scrape_configs[].metric_relabel_configs\n- a\n\n# -remoteWrite.relabelConfig\n- b\n\n# -remoteWrite.urlRelabelConfig=remote-write-url-1\n- c\n"
        );
    }
}
