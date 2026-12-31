//! The HTML form of the relabel debug pages, `debug.qtpl`, rendered from the data of the
//! JSON form, which is what `esm_protocol::promrelabel` offers.
use std::fmt::Write;

use esm_http::htmlcomponents::{common_header, error_notification, navbar};
use esm_http::url::query_escape;
use serde::Deserialize;

use crate::targetstatus::html::{esc, target_link};

const SCRIPT: &str = r##"<script>function setRelabelDebugFormMethod(form) {form.method = (form.elements["relabel_configs"].value.length + form.elements["metric"].value.length > 1000) ? "POST" : "GET";}function reloadRelabelConfigs(select) {if (!confirm('Reload will discard all modifications to the current configuration. Continue?')) {select.value = select.prevValue;return;}document.getElementById('reload_url_relabel_configs').value = '1';setRelabelDebugFormMethod(select.form);select.form.submit();}function initRelabelConfigsHighlight() {var ta = document.getElementById('relabel-configs-input');var bd = document.getElementById('relabel-configs-backdrop');if (!ta || !bd) return;function escapeHtml(s) {return s.replace(/&/g,'&amp;').replace(/</g,'&lt;').replace(/>/g,'&gt;');}function highlight(text) {return text.split('\n').map(function(line) {var e = escapeHtml(line);return /^\s*#/.test(line)? '<span style="color:#999">'+e+'</span>': '<span style="color:#212529">'+e+'</span>';}).join('\n');}function update() { bd.innerHTML = highlight(ta.value)+'\n'; }ta.addEventListener('input', update);ta.addEventListener('scroll', function() { bd.scrollTop = ta.scrollTop; });update();}document.addEventListener('DOMContentLoaded', initRelabelConfigsHighlight);</script>"##;

const HIGHLIGHT_COMMENT: &str = "<!-- the following text area css was generated with the help of AI to display yaml comments (starting with #) in gray. it could be rewritten in the future -->";

/// The JSON form of the debug response.
#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct Debug {
    error: Option<String>,
    steps: Vec<Step>,
    original_labels: Option<String>,
    resulting_labels: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Step {
    /// The labels as HTML.
    in_labels: String,
    out_labels: String,
    rule: String,
    errors: Errors,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Errors {
    in_labels_msg: Option<String>,
    out_labels_msg: Option<String>,
}

/// What the page shows besides the steps.
pub(super) struct Page<'a> {
    pub is_target_relabel: bool,
    pub target_id: &'a str,
    /// Empty unless known.
    pub target_url: &'a str,
    pub metric: &'a str,
    pub relabel_configs: &'a str,
    /// The number of remote write URLs to choose from, and the chosen one.
    pub url_count: usize,
    pub url_index: usize,
}

pub(super) fn render(out: &mut String, page: &Page, debug: &Debug) {
    // In links the id is percent-encoded: it comes from the request.
    let link_id = query_escape(page.target_id);
    out.push_str(r#"<!DOCTYPE html><html lang="en"><head>"#);
    common_header(out);
    out.push_str("<title>Metric relabel debug</title>");
    out.push_str(SCRIPT);
    out.push_str("</head><body>");
    navbar(out);
    out.push_str(concat!(
        r#"<div class="container-fluid">"#,
        r#"<a href="https://docs.victoriametrics.com/victoriametrics/relabeling/" target="_blank">Relabeling Cookbook</a> | "#,
        r#"<a href="https://docs.victoriametrics.com/victoriametrics/relabeling/#relabeling-stages" target="_blank">Relabeling Stages</a>"#,
    ));
    if !page.target_id.is_empty() {
        let (path, title) = match page.target_url.is_empty() {
            false => ("metric", "Metric"),
            true => ("target", "Target"),
        };
        let _ = write!(out, r#" | <a href="{path}-relabel-debug?id={link_id}">{title} relabel debug</a>"#);
    }
    out.push_str("<br>");
    if let Some(e) = &debug.error {
        error_notification(out, e.strip_prefix("Error: ").unwrap_or(e));
    }
    out.push_str(r#"<div class="m-3"><form method="POST" onsubmit="setRelabelDebugFormMethod(this)">"#);
    form_inputs(out, page);
    if !page.target_id.is_empty() {
        let _ = write!(out, r#"<input type="hidden" name="id" value="{}" />"#, esc(page.target_id));
    }
    out.push_str(r#"<input type="submit" value="Submit" class="btn btn-primary m-1" />"#);
    if !page.target_id.is_empty() {
        // Go has a button with the id inside a script, where HTML escaping doesn't help.
        let _ = write!(out, r#"<a href="?id={link_id}" class="btn btn-secondary m-1">Reset All</a>"#);
    }
    out.push_str(r#"</form></div><div class="row"><main class="col-12">"#);
    steps(out, page, debug);
    out.push_str("</main></div></div></body></html>");
}

fn form_inputs(out: &mut String, page: &Page) {
    out.push_str("<div><!-- show remote write relabel reload only for scrape metric relabel debug and pure relabel debug. discovery debug should not display this section -->");
    if page.is_target_relabel {
        out.push_str("Configs:");
    } else {
        out.push_str(r#"<div><div class="m-1"><div class="d-flex align-items-center gap-2 mt-1">Configs:"#);
        if page.url_count > 0 {
            out.push_str(concat!(
                r#"<input type="hidden" name="reload_url_relabel_configs" id="reload_url_relabel_configs" value="" />"#,
                r#"<select name="url_relabel_configs_index" class="form-select form-select-sm w-auto" "#,
                r#"onfocus="this.prevValue=this.value" onchange="reloadRelabelConfigs(this)">"#,
            ));
            for i in 0..page.url_count {
                let selected = if i == page.url_index { r#" selected="selected""# } else { "" };
                let _ = write!(out, r#"<option value="{i}"{selected}>remote-write-url-{i}</option>"#);
            }
            out.push_str("</select>");
        }
        out.push_str("</div></div></div>");
    }
    out.push_str(HIGHLIGHT_COMMENT);
    out.push_str(concat!(
        r#"<div class="m-1" style="position:relative;height:15em;">"#,
        r#"<div id="relabel-configs-backdrop" style="position:absolute;top:0;left:0;right:0;bottom:0;pointer-events:none;overflow:hidden;font-family:monospace;white-space:pre-wrap;padding:0.375rem 0.75rem;border:1px solid transparent;"></div>"#,
        r#"<textarea id="relabel-configs-input" name="relabel_configs" class="form-control" style="position:absolute;top:0;left:0;height:100%;font-family:monospace;color:transparent;caret-color:#212529;background:transparent;resize:none;overflow-y:scroll;">"#,
    ));
    out.push_str(&esc(page.relabel_configs));
    out.push_str(concat!(
        r#"</textarea></div></div><div class="mt-2">A Time Series:<br/>"#,
        r#"<textarea name="metric" style="width: 100%; height: 5em; font-family: monospace" class="m-1" placeholder="up{job=&quot;job_name&quot;,instance=&quot;host:port&quot;}">"#,
    ));
    out.push_str(&esc(page.metric));
    out.push_str("</textarea></div>");
}

fn steps(out: &mut String, page: &Page, debug: &Debug) {
    let link_id = query_escape(page.target_id);
    if let Some(labels) = &debug.original_labels {
        let _ = write!(out, r#"<div class="m-3"><b>Original labels:</b> <samp>{labels}</samp></div>"#);
    }
    out.push_str(concat!(
        r#"<table class="table table-striped table-hover table-bordered table-sm"><thead><tr>"#,
        r#"<th scope="col" style="width: 5%">Step</th><th scope="col" style="width: 25%">Relabeling Rule</th>"#,
        r#"<th scope="col" style="width: 35%">Input Labels</th><th scope="col" stile="width: 35%">Output labels</a>"#,
        "</tr></thead><tbody>",
    ));
    for (i, step) in debug.steps.iter().enumerate() {
        let _ = write!(out, r#"<tr><td>{i}</td><td><b><pre class="m-2">{}</pre></b></td>"#, esc(&step.rule));
        let cells = [
            (&step.in_labels, &step.errors.in_labels_msg, "deleted and updated labels highlighted in red", "input"),
            (&step.out_labels, &step.errors.out_labels_msg, "added and updated labels highlighted in blue", "output"),
        ];
        let failed = cells.iter().any(|(labels, error, title, side)| {
            out.push_str("<td>");
            match error {
                None => {
                    let _ = write!(out, r#"<div class="m-2" style="font-size: 0.9em" title="{title}">{labels}</div>"#);
                }
                Some(e) => {
                    let _ = write!(
                        out,
                        r#"<div class="m-2" style="font-size: 0.9em; color: red" title="error parsing {side} labels"><pre>{}</pre></div>"#,
                        esc(e)
                    );
                    return true;
                }
            }
            out.push_str("</td>");
            false
        });
        // Like the template, the table ends at the first row which fails.
        if failed {
            break;
        }
        out.push_str("</tr>");
    }
    out.push_str("</tbody></table>");
    if let Some(labels) = &debug.resulting_labels {
        let _ = write!(out, r#"<div class="m-3"><b>Resulting labels:</b> <samp>{labels}</samp>"#);
        if !page.target_url.is_empty() {
            out.push_str("<div><b>Target URL:</b> ");
            target_link(out, page.target_url);
            if !page.target_id.is_empty() {
                let _ = write!(
                    out,
                    r#" (<a href="target_response?id={link_id}" target="_blank" title="click to fetch target response on behalf of the scraper">response</a>)"#
                );
            }
            out.push_str("</div>");
        }
        out.push_str("</div>");
    }
}
