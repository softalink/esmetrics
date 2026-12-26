//! Port of `metrics_api.go` and the `metrics_*_response.qtpl` templates.
//!
//! See <https://graphite-api.readthedocs.io/en/latest/api.html>

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write as _;
use std::sync::Arc;

use anyhow::{Context, Result, anyhow, bail};
use metricsql::{Regexp, compile_regexp};
use vm_http::httpserver::{Request, ResponseWriter, with_status_code};
use vm_http::httputil::{get_bool, get_time};
use vm_promql::promql::SearchQuery;
use vm_promql::searchutil::Deadline;
use vm_runtime::gofmt;
use vm_runtime::querytracer::Tracer;
use vm_util::stringsutil::{append_json_string, json_string};

use super::request::Args;
use super::storage::GraphiteStorage;

super::request_duration!(METRICS_FIND_DURATION, "/metrics/find");
super::request_duration!(METRICS_EXPAND_DURATION, "/metrics/expand");
super::request_duration!(METRICS_INDEX_DURATION, "/metrics/index.json");

/// The longest accepted `jsonp` callback.
const MAX_JSONP_LEN: usize = 128;

/// Whether `s` is a dot-separated chain of JavaScript identifiers in ASCII.
fn is_callback(s: &str) -> bool {
    let start = |b: u8| b.is_ascii_alphabetic() || matches!(b, b'_' | b'$');
    s.split('.')
        .all(|name| name.bytes().next().is_some_and(start) && name.bytes().all(|b| start(b) || b.is_ascii_digit()))
}

/// The `jsonp` arg, empty if missing. It becomes a part of a script which any page may load,
/// so nothing but the name of a callback is accepted; Go takes any text.
pub(crate) fn jsonp_arg(r: &mut Request) -> Result<String> {
    let jsonp = r.form_value("jsonp");
    if !jsonp.is_empty() && (jsonp.len() > MAX_JSONP_LEN || !is_callback(jsonp)) {
        let err = anyhow!(
            "invalid `jsonp` query arg; it must be a JavaScript callback name of at most {MAX_JSONP_LEN} bytes"
        );
        return Err(with_status_code(err, 400));
    }
    Ok(jsonp.to_owned())
}

/// Sets the headers of a response which is wrapped into `jsonp(..)` if `jsonp` isn't empty.
pub(crate) fn set_json_headers(w: &mut ResponseWriter, jsonp: &str) {
    let content_type = if jsonp.is_empty() { "application/json" } else { "text/javascript; charset=utf-8" };
    w.set_header("Content-Type", content_type);
    w.set_header("X-Content-Type-Options", "nosniff");
}

/// Writes `body` as the JSON response, wrapped into `jsonp(..)` if `jsonp` isn't empty.
pub(crate) fn write_response(w: &mut ResponseWriter, jsonp: &str, body: &str) -> Result<()> {
    set_json_headers(w, jsonp);
    if jsonp.is_empty() {
        w.write_all(body.as_bytes())?;
    } else {
        w.write_all(format!("{jsonp}({body})").as_bytes())?;
    }
    Ok(())
}

/// The JSON array of the strings.
pub(crate) fn json_strings<S: AsRef<str>>(items: &[S]) -> String {
    let mut dst = String::from("[");
    for (i, s) in items.iter().enumerate() {
        if i > 0 {
            dst.push(',');
        }
        append_json_string(&mut dst, s.as_ref(), true);
    }
    dst.push(']');
    dst
}

/// The `delimiter` arg, which must be a single char.
fn get_delimiter(r: &mut Request) -> Result<String> {
    let delimiter = r.form_value("delimiter");
    if delimiter.len() > 1 {
        bail!("`delimiter` query arg must contain only a single char");
    }
    Ok(if delimiter.is_empty() { ".".to_owned() } else { delimiter.to_owned() })
}

fn get_label(r: &mut Request) -> String {
    let label = r.form_value("label");
    if label == "__name__" { String::new() } else { label.to_owned() }
}

/// The `from` and `until` args in milliseconds.
fn get_time_range(r: &mut Request, start_nanos: i64) -> Result<(i64, i64)> {
    let from = get_time(r, "from", 0)?;
    let until = get_time(r, "until", start_nanos / 1_000_000)?;
    Ok((from, until))
}

/// Handles `/metrics/find`.
pub fn metrics_find_handler(
    storage: &Arc<dyn GraphiteStorage>,
    deadline: &Deadline,
    start_nanos: i64,
    w: &mut ResponseWriter,
    r: &mut Request,
) -> Result<()> {
    let jsonp = jsonp_arg(r)?;
    let mut format = r.form_value("format").to_owned();
    if format.is_empty() {
        format = "treejson".to_owned();
    }
    if format != "treejson" && format != "completer" {
        bail!("unexpected \"format\" query arg: {}; expecting \"treejson\" or \"completer\"", gofmt::quote(&format));
    }
    let mut query = r.form_value("query").to_owned();
    if query.is_empty() {
        bail!("expecting non-empty `query` arg");
    }
    let delimiter = get_delimiter(r)?;
    if get_bool(r, "automatic_variants") {
        query = add_automatic_variants(&query, &delimiter);
    }
    if format == "completer" {
        query = query.replace("..", ".*");
        if !query.ends_with('*') {
            query.push('*');
        }
    }
    let leaves_only = get_bool(r, "leavesOnly");
    let wildcards = get_bool(r, "wildcards");
    let label = get_label(r);
    let time_range = get_time_range(r, start_nanos)?;

    let finder = Finder::new(storage, deadline, time_range, &label, &delimiter, false);
    let mut paths = finder.find("", &query, 0)?;
    if leaves_only {
        paths = filter_leaves(paths, &delimiter);
    }
    paths.sort_unstable();
    paths.dedup();
    sort_paths(&mut paths, &delimiter);
    let body = if format == "completer" {
        find_response_completer(&paths, &delimiter, wildcards)
    } else {
        find_response_tree_json(&paths, &delimiter, wildcards)
    };
    write_response(w, &jsonp, &body)?;
    METRICS_FIND_DURATION.update_duration(start_nanos);
    Ok(())
}

/// Handles `/metrics/expand`.
pub fn metrics_expand_handler(
    storage: &Arc<dyn GraphiteStorage>,
    deadline: &Deadline,
    start_nanos: i64,
    w: &mut ResponseWriter,
    r: &mut Request,
) -> Result<()> {
    let jsonp = jsonp_arg(r)?;
    let queries = Args::new(r).all("query");
    let Some(first) = queries.first() else { bail!("missing `query` arg") };
    let group_by_expr = get_bool(r, "groupByExpr");
    let leaves_only = get_bool(r, "leavesOnly");
    let label = get_label(r);
    let delimiter = get_delimiter(r)?;
    let time_range = get_time_range(r, start_nanos)?;

    let finder = Finder::new(storage, deadline, time_range, &label, &delimiter, true);
    let mut m = BTreeMap::new();
    for query in &queries {
        let mut paths = finder.find("", query, 0)?;
        if leaves_only {
            paths = filter_leaves(paths, &delimiter);
        }
        m.insert(query.clone(), paths);
    }
    if group_by_expr {
        let results: Vec<String> = m
            .into_iter()
            .map(|(query, mut paths)| {
                sort_paths(&mut paths, &delimiter);
                format!("{}:{}", json_string(&query), json_strings(&paths))
            })
            .collect();
        return write_response(w, &jsonp, &format!("{{\"results\":{{{}}}}}", results.join(",")));
    }
    let mut paths = if m.len() > 1 {
        m.into_values().flatten().collect::<BTreeSet<_>>().into_iter().collect()
    } else {
        m.remove(first).unwrap_or_default()
    };
    sort_paths(&mut paths, &delimiter);
    write_response(w, &jsonp, &json_strings(&paths))?;
    METRICS_EXPAND_DURATION.update_duration(start_nanos);
    Ok(())
}

/// Handles `/metrics/index.json`.
pub fn metrics_index_handler(
    storage: &Arc<dyn GraphiteStorage>,
    deadline: &Deadline,
    start_nanos: i64,
    w: &mut ResponseWriter,
    r: &mut Request,
) -> Result<()> {
    let jsonp = jsonp_arg(r)?;
    let sq = SearchQuery::new(0, i64::MAX, Vec::new(), 0);
    let qt = Tracer::new(false, format_args!(""));
    let names = storage.label_values(&qt, "__name__", &sq, 0, deadline).context("cannot obtain metric names")?;
    write_response(w, &jsonp, &json_strings(&names))?;
    METRICS_INDEX_DURATION.update_duration(start_nanos);
    Ok(())
}

/// The maximum number of nested searches of a query. Go's stacks grow instead.
const MAX_FIND_DEPTH: usize = 128;

/// The search for the label values matching a query (`metricsFind`).
struct Finder<'a> {
    storage: &'a Arc<dyn GraphiteStorage>,
    deadline: &'a Deadline,
    time_range: (i64, i64),
    label: &'a str,
    delimiter: &'a str,
    is_expand: bool,
}

impl<'a> Finder<'a> {
    fn new(
        storage: &'a Arc<dyn GraphiteStorage>,
        deadline: &'a Deadline,
        time_range: (i64, i64),
        label: &'a str,
        delimiter: &'a str,
        is_expand: bool,
    ) -> Self {
        Self { storage, deadline, time_range, label, delimiter, is_expand }
    }

    fn suffixes(&self, prefix: &str) -> Result<Vec<String>> {
        let qt = Tracer::new(false, format_args!(""));
        let delimiter = self.delimiter.as_bytes()[0];
        let (min, max) = self.time_range;
        // A zero limit lets the storage use `maxTagValueSuffixesPerSearch`.
        self.storage.tag_value_suffixes(&qt, min, max, self.label, prefix, delimiter, 0, self.deadline)
    }

    fn find(&self, q_head: &str, q_tail: &str, depth: usize) -> Result<Vec<String>> {
        if depth > MAX_FIND_DEPTH {
            bail!("too many wildcard nodes in the query; the maximum is {MAX_FIND_DEPTH}");
        }
        let Some(n) = q_tail.find(['*', '{', '[']) else {
            let query = format!("{q_head}{q_tail}");
            let suffixes = self.suffixes(&query)?;
            if suffixes.is_empty() {
                return Ok(Vec::new());
            }
            if query.ends_with(self.delimiter) {
                return Ok(vec![query]);
            }
            return Ok(suffixes
                .iter()
                .filter(|s| s.is_empty() || *s == self.delimiter)
                .map(|s| format!("{query}{s}"))
                .collect());
        };
        if n == q_tail.len() - 1 && q_tail.ends_with('*') {
            let query = format!("{q_head}{}", &q_tail[..n]);
            return Ok(self.suffixes(&query)?.iter().map(|s| format!("{query}{s}")).collect());
        }
        let q_head = format!("{q_head}{}", &q_tail[..n]);
        let paths = self.find(&q_head, "*", depth + 1)?;
        let mut suffix = &q_tail[n..];
        let mut q_tail = "";
        if let Some(m) = suffix.find(self.delimiter) {
            q_tail = &suffix[m + 1..];
            suffix = &suffix[..=m];
        }
        let q_prefix = format!("{q_head}{suffix}");
        let re_prefix = get_regexp_for_query(&q_prefix, self.delimiter.as_bytes()[0])
            .with_context(|| format!("cannot convert query {} to regexp", gofmt::quote(&q_prefix)))?;
        let mut results = Vec::new();
        for path in paths {
            if !re_prefix.is_match(&path) {
                continue;
            }
            if q_tail.is_empty() {
                results.push(path);
                continue;
            }
            let full_paths = self.find(&path, q_tail, depth + 1)?;
            if self.is_expand {
                results.extend(full_paths);
            } else {
                results.extend(full_paths.iter().map(|p| format!("{q_prefix}{}", p.get(path.len()..).unwrap_or(""))));
            }
        }
        Ok(results)
    }
}

fn add_automatic_variants(query: &str, delimiter: &str) -> String {
    let parts: Vec<String> = query
        .split(delimiter)
        .map(|p| if p.contains(',') && !p.contains('{') { format!("{{{p}}}") } else { p.to_owned() })
        .collect();
    parts.join(delimiter)
}

fn filter_leaves(mut paths: Vec<String>, delimiter: &str) -> Vec<String> {
    paths.retain(|p| !p.ends_with(delimiter));
    paths
}

/// Sorts the nodes (ending with the delimiter) before the leaves.
fn sort_paths(paths: &mut [String], delimiter: &str) {
    paths.sort_by(|a, b| b.ends_with(delimiter).cmp(&a.ends_with(delimiter)).then_with(|| a.cmp(b)));
}

/// The maximum number of `{` in a query, which bounds the recursion of the conversion.
const MAX_BRACES: usize = 100;

fn get_regexp_for_query(query: &str, delimiter: u8) -> Result<Arc<Regexp>> {
    if query.bytes().filter(|&c| c == b'{').count() > MAX_BRACES {
        return Err(anyhow!("too many `{{` chars in the query; the maximum is {MAX_BRACES}"));
    }
    let delimiter = quote_meta(&(delimiter as char).to_string());
    let (mut s, _) = regexp_string_for_query(query, &delimiter, false);
    if !s.ends_with(&delimiter) {
        s.push_str(&delimiter);
        s.push('?');
    }
    compile_regexp(&format!("^{s}$"))
}

/// `regexp.QuoteMeta`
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

/// Converts the Graphite query into a regexp. For a subquery, it stops at `,` and `}` and
/// returns the unparsed tail.
fn regexp_string_for_query<'a>(mut query: &'a str, delimiter: &str, is_subquery: bool) -> (String, &'a str) {
    let mut a = String::new();
    loop {
        let Some(n) = query.find(['*', '{', '[', ',', '}']) else {
            a.push_str(&quote_meta(query));
            return (a, "");
        };
        a.push_str(&quote_meta(&query[..n]));
        query = &query[n..];
        match query.as_bytes()[0] {
            b',' | b'}' => {
                if is_subquery {
                    return (a, query);
                }
                a.push_str(&quote_meta(&query[..1]));
                query = &query[1..];
            }
            b'*' => {
                a.push_str("[^");
                a.push_str(delimiter);
                a.push_str("]*");
                query = &query[1..];
            }
            b'{' => {
                let mut options = Vec::new();
                loop {
                    let (option, tail) = regexp_string_for_query(&query[1..], delimiter, true);
                    options.push(option);
                    if tail.is_empty() {
                        a.push_str("\\{");
                        a.push_str(&options.join(","));
                        return (a, "");
                    }
                    if let Some(rest) = tail.strip_prefix('}') {
                        a.push_str("(?:");
                        a.push_str(&options.join("|"));
                        a.push(')');
                        query = rest;
                        break;
                    }
                    // The tail starts with `,`.
                    query = tail;
                }
            }
            _ => {
                let Some(n) = query.find(']') else {
                    a.push_str(&quote_meta(query));
                    return (a, "");
                };
                a.push_str(&query[..=n]);
                query = &query[n + 1..];
            }
        }
    }
}

/// `name` in a path such as `a.b.name.`
fn metric_path_name(path: &str, delimiter: &str) -> String {
    let mut name = path;
    while let Some(n) = name.strip_suffix(delimiter) {
        name = n;
    }
    if let Some(n) = name.rfind(delimiter) {
        name = &name[n + 1..];
    }
    json_string(name)
}

fn find_response_completer(paths: &[String], delimiter: &str, add_wildcards: bool) -> String {
    let mut metrics: Vec<String> = paths
        .iter()
        .map(|path| {
            format!(
                "{{\"path\":{},\"name\":{},\"is_leaf\":{}}}",
                json_string(path),
                metric_path_name(path, delimiter),
                u8::from(!path.ends_with(delimiter))
            )
        })
        .collect();
    if add_wildcards && paths.len() > 1 {
        metrics.push("{\"name\": \"*\"}".to_owned());
    }
    format!("{{\"metrics\":[{}]}}", metrics.join(","))
}

fn tree_node(id: &str, text: &str, is_node: bool) -> String {
    let (children, leaf) = if is_node { (1, 0) } else { (0, 1) };
    format!(
        "{{\"id\":{},\"text\":{text},\"allowChildren\":{children},\"expandable\":{children},\"leaf\":{leaf}}}",
        json_string(id)
    )
}

fn find_response_tree_json(paths: &[String], delimiter: &str, add_wildcards: bool) -> String {
    let mut paths = paths.to_vec();
    if paths.len() > 1 {
        paths.sort_unstable();
        // Substitute `path` and `path<delimiter>` with `path<delimiter><delimiter>`, as
        // carbonapi does.
        let mut dst: Vec<String> = Vec::with_capacity(paths.len());
        for path in paths {
            match dst.last_mut() {
                Some(prev)
                    if path.len() == prev.len() + 1 && path.ends_with(delimiter) && path.starts_with(prev.as_str()) =>
                {
                    *prev = path + delimiter;
                }
                _ => dst.push(path),
            }
        }
        paths = dst;
    }
    let mut nodes: Vec<String> = paths
        .iter()
        .map(|path| {
            let mut id = path.as_str();
            let is_node = id.ends_with(delimiter);
            if is_node && id[..id.len() - 1].ends_with(delimiter) {
                id = &id[..id.len() - 2];
            }
            tree_node(id, &metric_path_name(path, delimiter), is_node)
        })
        .collect();
    if add_wildcards && paths.len() > 1 {
        let mut path = paths[0].as_str();
        while let Some(p) = path.strip_suffix(delimiter) {
            path = p;
        }
        let id = format!("{}*", path.rfind(delimiter).map_or("", |n| &path[..=n]));
        let is_node = paths.iter().any(|p| p.ends_with(delimiter));
        // The template has a space before this text.
        nodes.push(tree_node(&id, " \"*\"", is_node));
    }
    format!("[{}]", nodes.join(","))
}

#[cfg(test)]
mod tests;
