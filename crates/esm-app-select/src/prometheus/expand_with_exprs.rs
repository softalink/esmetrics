//! `expand-with-exprs.qtpl` with the handlers of `/expand-with-exprs` and `/prettify-query`.
use std::io::Write;

use anyhow::{Result, anyhow};
use esm_http::httpserver::{self, Request, ResponseWriter};
use esm_promql::searchutil::get_max_query_len;
use esm_runtime::gofmt::Quoted;

use super::json::{append_html_escaped, append_json_string};

const PAGE_HEAD: &str = r#"<html><head><title>Expand WITH expressions</title><style>p { font-weight: bold }textarea { margin: 1em }</style></head><body><div><form method="get"><div><p><a href="https://docs.victoriametrics.com/victoriametrics/metricsql/">MetricsQL</a> query with optional WITH expressions:</p><textarea name="query" style="height: 15em; width: 90%">"#;
const PAGE_MIDDLE: &str = r#"</textarea><br/><input type="submit" value="Expand" /><p><a href="https://docs.victoriametrics.com/victoriametrics/metricsql/">MetricsQL</a> query after expanding WITH expressions and applying other optimizations:</p><textarea style="height: 5em; width: 90%" readonly="readonly">"#;
const TUTORIAL: &str = include_str!("expand_with_exprs_tutorial.html");

/// Fails if the query is longer than `-search.maxQueryLen`.
pub(super) fn check_query_len(query: &str) -> Result<()> {
    let max_len = get_max_query_len();
    if query.len() <= max_len {
        return Ok(());
    }
    Err(httpserver::invalid_param_error(anyhow!(
        "too long query; got {} bytes; mustn't exceed `-search.maxQueryLen={max_len}` bytes",
        query.len()
    )))
}

/// Returns the `query` arg, or sends an error if it is too long.
fn get_query(w: &mut ResponseWriter, r: &mut Request) -> Option<String> {
    let query = r.form_value("query").to_owned();
    if let Err(e) = check_query_len(&query) {
        httpserver::log_http_error(r, &format!("{e:#}"));
        httpserver::send_prometheus_error(w, r, &e);
        return None;
    }
    Some(query)
}

/// Sends the body. Errors aren't reported, since nobody is there to read them.
fn send(w: &mut ResponseWriter, body: &[u8]) {
    let _ = w.write_all(body);
}

fn expand(query: &str) -> Result<String> {
    let e = metricsql::parse(query)?;
    Ok(metricsql::optimize(&e).to_string())
}

/// Handles `/expand-with-exprs`.
pub fn expand_with_exprs(w: &mut ResponseWriter, r: &mut Request) {
    let Some(query) = get_query(w, r) else { return };
    if r.form_value("format") == "json" {
        w.set_header("Content-Type", "application/json");
        httpserver::enable_cors(w, r);
        send(w, &expand_response_json(&query));
    } else {
        send(w, &expand_response_html(&query));
    }
}

/// `ExpandWithExprsResponse`
fn expand_response_html(query: &str) -> Vec<u8> {
    let mut dst = PAGE_HEAD.as_bytes().to_vec();
    append_html_escaped(&mut dst, query.as_bytes());
    dst.extend_from_slice(PAGE_MIDDLE.as_bytes());
    if !query.is_empty() {
        match expand(query) {
            Ok(expr) => append_html_escaped(&mut dst, expr.as_bytes()),
            Err(e) => {
                // The template has no space after the colon.
                dst.extend_from_slice(b"Cannot parse query:");
                append_html_escaped(&mut dst, format!("{e:#}").as_bytes());
            }
        }
    }
    dst.extend_from_slice(b"</textarea></div></form></div><div>");
    dst.extend_from_slice(TUTORIAL.as_bytes());
    dst.extend_from_slice(b"</div></body></html>");
    dst
}

/// `ExpandWithExprsJSONResponse`
fn expand_response_json(query: &str) -> Vec<u8> {
    if query.is_empty() {
        return br#"{"status": "error","error": "query string cannot be empty"}"#.to_vec();
    }
    let mut dst = Vec::new();
    match expand(query) {
        Ok(expr) => {
            dst.extend_from_slice(br#"{"status": "success","expr":"#);
            append_json_string(&mut dst, expr.as_bytes());
        }
        Err(e) => {
            dst.extend_from_slice(br#"{"status": "error","error":"#);
            append_json_string(&mut dst, format!("Cannot parse query: {e:#}").as_bytes());
        }
    }
    dst.push(b'}');
    dst
}

/// Handles `/prettify-query`.
pub fn prettify_query(w: &mut ResponseWriter, r: &mut Request) {
    let Some(query) = get_query(w, r) else { return };
    w.set_header("Content-Type", "application/json");
    httpserver::enable_cors(w, r);
    let body = match metricsql::prettify(&query) {
        Ok(query) => format!(r#"{{"status": "success", "query": {}}}"#, Quoted(&query)),
        Err(e) => format!(r#"{{"status": "error", "msg": {}}}"#, Quoted(&format!("{e:#}"))),
    };
    send(w, body.as_bytes());
}
