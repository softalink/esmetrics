//! The series name, tag and path helpers of `transform.go`.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use esm_runtime::gofmt;

use super::series::go_int;
use crate::graphiteql::{Expr, parse};

pub(crate) type Tags = BTreeMap<String, String>;

pub(crate) fn unmarshal_tags(s: &str) -> Tags {
    let mut m = Tags::new();
    if s.is_empty() {
        return m;
    }
    let mut parts = s.split(';');
    m.insert("name".to_owned(), parts.next().unwrap_or("").to_owned());
    for (k, v) in parts.filter_map(|x| x.split_once('=')) {
        m.insert(k.to_owned(), v.to_owned());
    }
    m
}

pub(crate) fn marshal_tags(m: &Tags) -> String {
    let mut parts: Vec<String> = m.iter().filter(|(k, _)| *k != "name").map(|(k, v)| format!("{k}={v}")).collect();
    parts.sort();
    parts.insert(0, m.get("name").cloned().unwrap_or_default());
    parts.join(";")
}

pub(crate) fn format_key_from_tags(tags: &Tags, tag_keys: &BTreeSet<String>, default_name: &str) -> String {
    let mut new_tags: Tags = tag_keys.iter().map(|k| (k.clone(), tags.get(k).cloned().unwrap_or_default())).collect();
    if !tag_keys.contains("name") {
        new_tags.insert("name".to_owned(), default_name.to_owned());
    }
    marshal_tags(&new_tags)
}

pub(crate) fn is_serial_func(func_name: &str) -> bool {
    matches!(func_name, "diff" | "first" | "last" | "current" | "pow")
}

pub(crate) fn format_paths_from_series_expressions(expressions: &[String], sort_paths: bool) -> String {
    let mut visited = HashSet::new();
    let mut paths: Vec<&str> = expressions.iter().map(String::as_str).filter(|p| visited.insert(*p)).collect();
    if sort_paths {
        paths.sort_unstable();
    }
    paths.join(",")
}

pub(crate) fn format_aggr_func_for_series_names(func_name: &str, series_names: &[String]) -> String {
    if series_names.is_empty() {
        return "None".to_owned();
    }
    let paths = format_paths_from_series_expressions(series_names, !is_serial_func(func_name));
    format!("{func_name}Series({paths})")
}

pub(crate) fn format_aggr_func_for_percent_series_names(func_name: &str, series_names: &[String]) -> String {
    match series_names {
        [name] => name.clone(),
        _ => format_aggr_func_for_series_names(func_name, series_names),
    }
}

/// Handles negative indexes as Python does.
pub(crate) fn get_absolute_node_index(index: i64, size: i64) -> Option<usize> {
    let index = if index < 0 { size.saturating_add(index) } else { index };
    (0..size).contains(&index).then_some(index as usize)
}

/// Joins the path nodes of `name` (for numbers) and tag values (for strings) listed in `nodes`.
pub(crate) fn get_name_from_nodes(name: &str, tags: &Tags, nodes: &[Expr]) -> String {
    if nodes.is_empty() {
        return String::new();
    }
    let path = get_path_from_name(name);
    let parts: Vec<&str> = path.split('.').collect();
    let mut dst: Vec<&str> = Vec::new();
    for node in nodes {
        match node {
            Expr::Number(n) => {
                if let Some(i) = get_absolute_node_index(go_int(*n), parts.len() as i64) {
                    dst.push(parts[i]);
                }
            }
            Expr::String(s) => {
                if let Some(v) = tags.get(&**s).filter(|v| !v.is_empty()) {
                    dst.push(v);
                }
            }
            _ => {}
        }
    }
    dst.join(".")
}

pub(crate) fn get_path_from_name(s: &str) -> String {
    let Ok(mut expr) = parse(s) else { return s.to_owned() };
    loop {
        expr = match &expr {
            Expr::Metric(query) => return query.to_string(),
            Expr::Func(fe) => {
                let metric = fe.args.iter().find_map(|a| match &a.expr {
                    Expr::Metric(q) => Some(q.to_string()),
                    _ => None,
                });
                if let Some(q) = metric {
                    return q;
                }
                let Some(first) = fe.args.first() else { return s.to_owned() };
                first.expr.clone()
            }
            Expr::String(v) => return v.to_string(),
            Expr::Number(n) => return gofmt::format_g(*n),
            Expr::Bool(b) => return b.to_string(),
            Expr::None => return s.to_owned(),
        };
    }
}
