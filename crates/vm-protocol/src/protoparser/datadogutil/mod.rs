//! `lib/protoparser/datadogutil`: helpers shared by the DataDog protocols.
use anyhow::{Result, anyhow, bail};
use serde_json::{Map, Value};
use vm_runtime::flag;
use vm_runtime::flagutil::Bytes;

flag!(pub MAX_INSERT_REQUEST_SIZE: Bytes, "datadog.maxInsertRequestSize", Bytes::new(64 * 1024 * 1024),
    "The maximum size in bytes of a single DataDog POST request to /datadog/api/v2/series");
flag!(pub SANITIZE_METRIC_NAME: bool, "datadog.sanitizeMetricName", true,
    "Sanitize metric names for the ingested DataDog data to comply with DataDog behaviour described at \
     https://docs.datadoghq.com/metrics/custom_metrics/#naming-custom-metrics");

/// Splits a `name:value` tag. A tag without a value gets `no_label_value`.
pub fn split_tag(tag: &str) -> (&str, &str) {
    tag.split_once(':').unwrap_or((tag, "no_label_value"))
}

/// Sanitizes a metric name as DataDog does: unsupported characters become `_`, repeated
/// underscores collapse, and underscores around dots are dropped.
pub fn sanitize_name(name: &str) -> String {
    let mut collapsed = String::with_capacity(name.len());
    for c in name.chars() {
        let c = if c.is_ascii_alphanumeric() || c == '.' { c } else { '_' };
        if c != '_' || !collapsed.ends_with('_') {
            collapsed.push(c);
        }
    }
    let mut out = String::with_capacity(collapsed.len());
    let mut after_dot = false;
    for c in collapsed.chars() {
        match c {
            '.' => {
                if out.ends_with('_') && !after_dot {
                    out.pop();
                }
                out.push('.');
                after_dot = true;
                continue;
            }
            '_' if after_dot => {}
            c => out.push(c),
        }
        after_dot = false;
    }
    out
}

/// Field access with the semantics of Go's `encoding/json`: names match case-insensitively,
/// unknown fields are ignored and `null` leaves the zero value.
pub(crate) fn object<'v>(v: &'v Value, what: &str) -> Result<&'v Map<String, Value>> {
    match v {
        Value::Object(m) => Ok(m),
        _ => bail!("json: cannot unmarshal {} into {what}", kind(v)),
    }
}

pub(crate) fn field<'v>(m: &'v Map<String, Value>, name: &str) -> Option<&'v Value> {
    m.get(name)
        .or_else(|| m.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v))
        .filter(|v| !v.is_null())
}

fn kind(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Bool(_) => "bool",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

fn mismatch(v: &Value, what: &str) -> anyhow::Error {
    anyhow!("json: cannot unmarshal {} into Go value of type {what}", kind(v))
}

pub(crate) fn string(m: &Map<String, Value>, name: &str) -> Result<String> {
    match field(m, name) {
        None => Ok(String::new()),
        Some(Value::String(s)) => Ok(s.clone()),
        Some(v) => Err(mismatch(v, "string")),
    }
}

pub(crate) fn array<'v>(m: &'v Map<String, Value>, name: &str) -> Result<&'v [Value]> {
    match field(m, name) {
        None => Ok(&[]),
        Some(Value::Array(a)) => Ok(a),
        Some(v) => Err(mismatch(v, "slice")),
    }
}

pub(crate) fn strings(m: &Map<String, Value>, name: &str) -> Result<Vec<String>> {
    array(m, name)?
        .iter()
        .map(|v| match v {
            Value::String(s) => Ok(s.clone()),
            Value::Null => Ok(String::new()),
            v => Err(mismatch(v, "string")),
        })
        .collect()
}

pub(crate) fn float(v: &Value) -> Result<f64> {
    match v {
        Value::Null => Ok(0.0),
        Value::Number(n) => n.as_f64().ok_or_else(|| mismatch(v, "float64")),
        v => Err(mismatch(v, "float64")),
    }
}

/// Declares the metrics of a DataDog stream parser and its `read` of the request body.
macro_rules! datadog_stream {
    ($protocol:literal) => {
        static METRICS: std::sync::LazyLock<crate::protoparser::protoparserutil::StreamMetrics> =
            std::sync::LazyLock::new(|| crate::protoparser::protoparserutil::StreamMetrics::new($protocol));
        static UNMARSHAL_ERRORS: std::sync::LazyLock<std::sync::Arc<vm_runtime::metrics::Counter>> =
            std::sync::LazyLock::new(|| {
                vm_runtime::metrics::get_or_create_counter(concat!(
                    "vm_protoparser_unmarshal_errors_total{type=\"",
                    $protocol,
                    "\"}"
                ))
            });
        inventory::submit! {
            vm_runtime::metrics::Init(|| {
                std::sync::LazyLock::force(&METRICS);
                std::sync::LazyLock::force(&UNMARSHAL_ERRORS);
            })
        }

        fn read(
            r: impl std::io::Read,
            encoding: &str,
            callback: impl FnOnce(&[u8]) -> anyhow::Result<()>,
        ) -> anyhow::Result<()> {
            METRICS.read_calls.inc();
            let flag = &crate::protoparser::datadogutil::MAX_INSERT_REQUEST_SIZE;
            crate::protoparser::protoparserutil::read_uncompressed_data(r, encoding, flag.get(), flag.name, callback)
                .map_err(|e| {
                    METRICS.read_errors.inc();
                    e.context("cannot decode DataDog protocol data")
                })
        }
    };
}
pub(crate) use datadog_stream;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_tag() {
        let f = |s: &str, name: &str, value: &str| assert_eq!(super::split_tag(s), (name, value), "{s}");
        f("", "", "no_label_value");
        f("foo", "foo", "no_label_value");
        f("foo:bar", "foo", "bar");
        f(":bar", "", "bar");
    }

    #[test]
    fn sanitize_name() {
        let f = |s: &str, want: &str| assert_eq!(super::sanitize_name(s), want, "{s}");
        f("before.dot.metric!.name", "before.dot.metric.name");
        f("after.dot.metric.!name", "after.dot.metric.name");
        f("in.the.middle.met!ric.name", "in.the.middle.met_ric.name");
        f("before.and.after.and.middle.met!ric!.!name", "before.and.after.and.middle.met_ric.name");
        f("many.consecutive.met!!!!ric!!.!!name", "many.consecutive.met_ric.name");
        f("many.non.consecutive.m!e!t!r!i!c!.!name", "many.non.consecutive.m_e_t_r_i_c.name");
        f("how.about.underscores_.!_metric!_!.__!!name", "how.about.underscores.metric.name");
        f("how.about.underscores.middle.met!_!_ric.name", "how.about.underscores.middle.met_ric.name");
    }
}
