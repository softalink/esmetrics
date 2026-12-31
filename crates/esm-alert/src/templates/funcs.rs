//! The functions of templates. See <https://prometheus.io/docs/prometheus/latest/configuration/template_reference/>

// Translated from app/vmalert/templates/template.go of VictoriaMetrics to Rust and modified. The original has this notice:
//
// Copyright 2013 The Prometheus Authors
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
// http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

use std::collections::HashMap;
use std::net::IpAddr;

use esm_gotemplate::fmt::{format_float, sprint};
use esm_gotemplate::time::{Duration, Time};
use esm_gotemplate::{ArgType, Func, FuncMap, Result, Value};
use esm_http::netutil::{join_host_port, split_host_port};
use esm_http::url::{path_escape, query_escape};
use esm_protocol::promrelabel;
use esm_runtime::clock;
use esm_runtime::gofmt::quote;
use esm_util::formatutil::humanize_bytes;
use esm_util::stringsutil::json_string;
use esm_util::timeutil;
use metricsql::compile_regexp;

use super::{METRIC, METRICS, metric_value, metrics_value};
use crate::esmalertutil::{html_escape, parse_float};

pub(super) fn template_funcs() -> FuncMap {
    let mut funcs = string_funcs();
    funcs.extend(number_funcs());
    funcs.extend(time_funcs());
    funcs.extend(url_funcs());
    funcs.extend(metric_funcs());
    funcs.extend(helper_funcs());
    funcs
}

fn text(v: &Value) -> &str {
    v.as_str().unwrap_or_default()
}

fn string_funcs() -> FuncMap {
    HashMap::from([
        ("title", Func::of_string(title)),
        ("toUpper", Func::of_string(|s| s.chars().map(to_upper).collect())),
        ("toLower", Func::of_string(|s| s.chars().map(|c| c.to_lowercase().next().unwrap_or(c)).collect())),
        // Deprecated: the functions below escape line breaks properly.
        ("crlfEscape", Func::of_string(|s| s.replace('\n', r"\n").replace('\r', r"\r"))),
        // For putting the string inside of a JSON string.
        ("quotesEscape", Func::of_string(quotes_escape)),
        // Makes a JSON string.
        ("jsonEscape", Func::of_string(json_string)),
        ("htmlEscape", Func::of_string(html_escape)),
        ("stripPort", Func::of_string(|s| split_host_port(s).map_or(s, |(host, _)| host).to_owned())),
        ("stripDomain", Func::of_string(strip_domain)),
        ("match", Func::new(&[ArgType::String; 2], |args| matches(text(&args[0]), text(&args[1])))),
        (
            "reReplaceAll",
            Func::new(&[ArgType::String; 3], |args| {
                replace_all(text(&args[0]), text(&args[1]), text(&args[2])).map(Value::from)
            }),
        ),
        ("parseDuration", Func::new(&[ArgType::String], |args| Ok(Value::Float(parse_duration(&args[0])?.seconds())))),
        ("parseDurationTime", Func::new(&[ArgType::String], |args| Ok(Value::Duration(parse_duration(&args[0])?)))),
    ])
}

fn quotes_escape(s: &str) -> String {
    let quoted = json_string(s);
    quoted[1..quoted.len() - 1].to_owned()
}

/// Go maps every character to a single one.
fn to_upper(c: char) -> char {
    let mut upper = c.to_uppercase();
    match (upper.next(), upper.next()) {
        (Some(u), None) => u,
        _ => c,
    }
}

/// `unicode.ToTitle`.
fn to_title(c: char) -> char {
    match c {
        '\u{1c4}'..='\u{1c6}' => '\u{1c5}',
        '\u{1c7}'..='\u{1c9}' => '\u{1c8}',
        '\u{1ca}'..='\u{1cc}' => '\u{1cb}',
        '\u{1f1}'..='\u{1f3}' => '\u{1f2}',
        // Georgian has no title case.
        '\u{10d0}'..='\u{10ff}' => c,
        _ => to_upper(c),
    }
}

/// `strings.Title`.
fn title(s: &str) -> String {
    let is_separator = |c: char| match c {
        '_' => false,
        c if c.is_ascii() => !c.is_ascii_alphanumeric(),
        c => c.is_whitespace(),
    };
    let mut previous = ' ';
    let mut convert = |c: char| {
        let converted = if is_separator(previous) { to_title(c) } else { c };
        previous = c;
        converted
    };
    s.chars().map(&mut convert).collect()
}

/// Removes the domain, and leaves the port.
fn strip_domain(s: &str) -> String {
    let (host, port) = split_host_port(s).unwrap_or((s, ""));
    if host.parse::<IpAddr>().is_ok() {
        return s.to_owned();
    }
    let host = host.split('.').next().unwrap_or(host);
    if port.is_empty() { host.to_owned() } else { join_host_port(host, port) }
}

fn matches(pattern: &str, s: &str) -> Result<Value> {
    let re = compile_regexp(pattern).map_err(|e| format!("{e:#}"))?;
    Ok(Value::Bool(re.is_match(s)))
}

/// `regexp.MustCompile(pattern).ReplaceAllString(s, template)`.
fn replace_all(pattern: &str, template: &str, s: &str) -> Result<String> {
    let re = compile_regexp(pattern).map_err(|e| {
        let quoted = if pattern.contains(|c: char| c == '`' || (c.is_control() && c != '\t')) {
            quote(pattern)
        } else {
            format!("`{pattern}`")
        };
        // The text of the panic in Go.
        format!("regexp: Compile({quoted}): {e:#}")
    })?;
    let expand = |captures: &regex::Captures| {
        let mut replacement = String::new();
        promrelabel::expand(&mut replacement, template, captures);
        replacement
    };
    Ok(re.replace_all(s, expand).into_owned())
}

fn parse_duration(v: &Value) -> Result<Duration> {
    timeutil::parse_duration(text(v)).map(Duration).map_err(|e| format!("{e:#}"))
}

fn to_float(v: &Value) -> Result<f64> {
    match v {
        Value::Float(f) => Ok(*f),
        Value::Int(n) | Value::Int64(n) => Ok(*n as f64),
        Value::Uint64(n) => Ok(*n as f64),
        Value::Str(s) => parse_float(s).map_err(|e| e.to_string()),
        _ => Err(format!("unexpected value type {}", sprint(std::slice::from_ref(v)))),
    }
}

/// Go's conversion on amd64.
fn to_int(v: f64) -> i64 {
    if (i64::MIN as f64..i64::MAX as f64).contains(&v) { v as i64 } else { i64::MIN }
}

/// `%.4g`.
fn short(v: f64) -> String {
    format_float(v, 'g', Some(4))
}

/// A function of a number.
fn of_number(f: fn(f64) -> String) -> Func {
    Func::new(&[ArgType::Any], move |args| Ok(f(to_float(&args[0])?).into()))
}

fn number_funcs() -> FuncMap {
    HashMap::from([
        ("humanize", of_number(humanize)),
        ("humanize1024", of_number(|v| if v.abs() > 1.0 && v.is_finite() { humanize_bytes(v) } else { short(v) })),
        ("humanizeDuration", of_number(humanize_duration)),
        ("humanizePercentage", of_number(|v| short(v * 100.0) + "%")),
        (
            "humanizeTimestamp",
            of_number(|v| if v.is_finite() { time_from_unix_timestamp(v).to_string() } else { short(v) }),
        ),
    ])
}

/// Scales a number below 1 up, and returns it with its prefix.
fn humanize_small(mut v: f64) -> String {
    let mut prefix = "";
    for p in ["m", "u", "n", "p", "f", "a", "z", "y"] {
        if v.abs() >= 1.0 {
            break;
        }
        prefix = p;
        v *= 1000.0;
    }
    short(v) + prefix
}

fn humanize(mut v: f64) -> String {
    if v == 0.0 || !v.is_finite() {
        return short(v);
    }
    if v.abs() < 1.0 {
        return humanize_small(v);
    }
    let mut prefix = "";
    for p in ["k", "M", "G", "T", "P", "E", "Z", "Y"] {
        if v.abs() < 1000.0 {
            break;
        }
        prefix = p;
        v /= 1000.0;
    }
    short(v) + prefix
}

fn humanize_duration(v: f64) -> String {
    if !v.is_finite() {
        return short(v);
    }
    if v == 0.0 {
        return short(v) + "s";
    }
    if v.abs() < 1.0 {
        return humanize_small(v) + "s";
    }
    let sign = if v < 0.0 { "-" } else { "" };
    let v = v.abs();
    let total = to_int(v);
    let (days, hours, minutes, seconds) = (total / 86400, total / 3600 % 24, total / 60 % 60, total % 60);
    if days != 0 {
        format!("{sign}{days}d {hours}h {minutes}m {seconds}s")
    } else if hours != 0 {
        format!("{sign}{hours}h {minutes}m {seconds}s")
    } else if minutes != 0 {
        format!("{sign}{minutes}m {seconds}s")
    } else {
        // For seconds, we display 4 significant digits.
        format!("{sign}{}s", short(v))
    }
}

/// The time with a resolution of milliseconds, in UTC.
fn time_from_unix_timestamp(t: f64) -> Time {
    let ms = to_int(t * 1e3);
    Time::unix(ms / 1000, ms % 1000 * 1_000_000).utc()
}

fn time_funcs() -> FuncMap {
    let to_time = Func::new(&[ArgType::Any], |args| {
        let v = to_float(&args[0])?;
        if !v.is_finite() {
            return Err(format!("cannot convert {} to time.Time", format_float(v, 'g', None)));
        }
        Ok(Value::Time(time_from_unix_timestamp(v)))
    });
    let format_time = Func::new(&[ArgType::String, ArgType::Any], |args| {
        let v = to_float(&args[1]).map_err(|e| format!("formatTime: {e}"))?;
        if !v.is_finite() {
            return Err(format!("formatTime: cannot convert {} to time", format_float(v, 'g', None)));
        }
        Ok(time_from_unix_timestamp(v).format(text(&args[0])).into())
    });
    let now = Func::new(&[], |_| Ok(Value::Float(clock::now_secs() as f64)));
    HashMap::from([("toTime", to_time), ("formatTime", format_time), ("now", now)])
}

fn url_funcs() -> FuncMap {
    // `load` replaces them. They are here for validating templates.
    let empty = || Func::new(&[], |_| Ok("".into()));
    HashMap::from([
        ("externalURL", empty()),
        ("pathPrefix", empty()),
        ("pathEscape", Func::of_string(path_escape)),
        ("queryEscape", Func::of_string(query_escape)),
    ])
}

fn label<'a>(metric: &'a Value, name: &str) -> &'a str {
    let Value::Struct(metric) = metric else { return "" };
    match metric.fields.first() {
        Some((_, Value::StrMap(labels))) => labels.get(name).map_or("", String::as_str),
        _ => "",
    }
}

fn items(metrics: &Value) -> &[Value] {
    if let Value::List { items, .. } = metrics { items } else { &[] }
}

/// The functions around `query`, such as in `{{ query "foo" | first | value }}`.
fn metric_funcs() -> FuncMap {
    // Replaced by `funcs_with_query`. For validating templates the result isn't empty, so that `first` works.
    let query = Func::new(&[ArgType::String], |_| Ok(metrics_value(vec![metric_value(Vec::new(), 0, 0.0)])));
    let first = Func::new(&[METRICS], |args| {
        items(&args[0]).first().cloned().ok_or_else(|| "first() called on vector with no elements".to_owned())
    });
    let value = Func::new(&[METRIC], |args| match &args[0] {
        Value::Struct(m) => Ok(m.fields.last().map_or(Value::Float(0.0), |(_, v)| v.clone())),
        _ => Ok(Value::Float(0.0)),
    });
    let sort_by_label = Func::new(&[ArgType::String, METRICS], |args| {
        let mut metrics = items(&args[1]).to_vec();
        metrics.sort_by(|a, b| label(a, text(&args[0])).cmp(label(b, text(&args[0]))));
        Ok(metrics_value(metrics))
    });
    HashMap::from([
        ("query", query),
        ("first", first),
        ("label", Func::new(&[ArgType::String, METRIC], |args| Ok(label(&args[1], text(&args[0])).into()))),
        ("value", value),
        ("strvalue", Func::new(&[METRIC], |args| Ok(label(&args[0], "__name__").into()))),
        ("sortByLabel", sort_by_label),
    ])
}

fn helper_funcs() -> FuncMap {
    // For passing several arguments to a template.
    let args = Func::variadic(&[ArgType::Any], |args| {
        let named = args.iter().enumerate().map(|(i, v)| (format!("arg{i}"), v.clone()));
        Ok(Value::AnyMap(std::sync::Arc::new(named.collect())))
    });
    let safe_html = Func::new(&[ArgType::String], |args| Ok(Value::Html(text(&args[0]).into())));
    HashMap::from([("args", args), ("safeHtml", safe_html)])
}
