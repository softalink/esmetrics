//! The Prometheus HTTP API.
use std::io::Read;

use anyhow::{Context as _, Result, anyhow, bail};
use esm_gotemplate::time::{RFC3339, Time};
use esm_http::client::Request;
use esm_runtime::gofmt::Quoted;
use serde::Deserialize;
use serde::de::{Deserializer, MapAccess, Visitor};
use serde_json::Value;
use serde_json::value::RawValue;

use super::client::{Client, decode_first_json, json_error, step};
use super::flags::{DISABLE_PATH_APPEND, DISABLE_STEP_PARAM};
use super::surrogates::{Unpaired, fix_unpaired};
use super::{Label, Metric, QueryResult};
use crate::esmalertutil::parse_float;

#[derive(Default, Deserialize)]
#[serde(default)]
struct Data {
    #[serde(rename = "resultType")]
    result_type: Option<String>,
    result: Option<Box<RawValue>>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Stats {
    #[serde(rename = "seriesFetched")]
    series_fetched: Option<String>,
}

#[derive(Deserialize)]
struct Response {
    #[serde(default)]
    status: Option<String>,
    #[serde(default, rename = "errorType")]
    error_type: Option<String>,
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    data: Option<Data>,
    #[serde(default)]
    stats: Option<Stats>,
    #[serde(default, rename = "isPartial")]
    is_partial: Option<bool>,
}

/// The members of an object in their order.
struct Labels(Vec<Label>);

impl<'de> Deserialize<'de> for Labels {
    fn deserialize<D: Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        struct Members;
        impl<'de> Visitor<'de> for Members {
            type Value = Labels;

            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("an object with string values")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> std::result::Result<Labels, A::Error> {
                let mut labels = Vec::with_capacity(map.size_hint().unwrap_or(8));
                while let Some((name, value)) = map.next_entry()? {
                    labels.push(Label { name, value });
                }
                Ok(Labels(labels))
            }
        }
        d.deserialize_map(Members)
    }
}

#[derive(Deserialize)]
struct InstantRow {
    #[serde(default)]
    metric: Option<Labels>,
    #[serde(default)]
    value: Option<Vec<Value>>,
}

/// A pair of a timestamp in seconds and a value.
fn parse_sample(sample: &[Value], shown: &dyn std::fmt::Display) -> Result<(i64, f64)> {
    let [ts, value] = sample else {
        let n = sample.len();
        bail!("object `value` in {shown} should contain 2 values, but contains {n} instead");
    };
    let ts = ts.as_f64().ok_or_else(|| anyhow!("error when parsing timestamp {ts} in {shown}: it isn't a number"))?;
    let text = value.as_str().ok_or_else(|| anyhow!("error when parsing `value` object {value}: it isn't a string"))?;
    let v = parse_float(text).with_context(|| format!("error when parsing float64 from {value} in {shown}"))?;
    Ok((ts as i64, v))
}

/// Parses the rows of an instant response, such as `[{"metric":{"__name__":"up"},"value":[1435781451.781,"1"]}]`.
pub(super) fn unmarshal_instant(data: &str) -> Result<Vec<Metric>> {
    // The rows are parsed one by one to keep the memory usage low.
    let rows: Option<Vec<&RawValue>> =
        serde_json::from_str(data).map_err(|e| anyhow!("cannot unmarshal metrics: {}", json_error(&e)))?;
    rows.unwrap_or_default().into_iter().map(unmarshal_instant_row).collect()
}

fn unmarshal_instant_row(row: &RawValue) -> Result<Metric> {
    let shown = Quoted(row.get());
    let parsed: InstantRow = serde_json::from_str(&fix_unpaired(row.get(), Unpaired::Keep))
        .map_err(|e| anyhow!("cannot parse metric object in {shown}: {e}"))?;
    let labels = parsed.metric.ok_or_else(|| anyhow!("can't find `metric` object in {shown}"))?.0;
    let value = parsed.value.ok_or_else(|| anyhow!("can't find `value` object in {shown}"))?;
    let (ts, v) = parse_sample(&value, &shown)?;
    Ok(Metric { labels, timestamps: vec![ts], values: vec![v] })
}

#[derive(Deserialize)]
struct RangeRow {
    #[serde(default)]
    metric: Option<std::collections::BTreeMap<String, String>>,
    #[serde(default)]
    values: Option<Vec<Vec<Value>>>,
}

fn unmarshal_range(data: &str) -> Result<Vec<Metric>> {
    let data = fix_unpaired(data, Unpaired::Replace);
    let rows: Option<Vec<RangeRow>> = serde_json::from_str(&data).map_err(|e| anyhow!("{}", json_error(&e)))?;
    let to_metric = |row: RangeRow| {
        let labels = row.metric.unwrap_or_default();
        let samples = row.values.unwrap_or_default();
        if samples.is_empty() {
            bail!("metric {labels:?} contains no values");
        }
        let samples: Vec<(i64, f64)> = samples
            .iter()
            .map(|s| parse_sample(s, &format_args!("{labels:?}")))
            .collect::<Result<_>>()
            .with_context(|| format!("metric {labels:?}"))?;
        let (timestamps, values) = samples.into_iter().unzip();
        Ok(Metric { labels: labels.into_iter().map(|(k, v)| Label::new(k, v)).collect(), timestamps, values })
    };
    rows.unwrap_or_default().into_iter().map(to_metric).collect()
}

fn unmarshal_scalar(data: &str) -> Result<Vec<Metric>> {
    let sample: Vec<Value> = serde_json::from_str(data).map_err(|e| anyhow!("{}", json_error(&e)))?;
    let (ts, v) = parse_sample(&sample, &"the scalar")?;
    Ok(vec![Metric { labels: Vec::new(), timestamps: vec![ts], values: vec![v] }])
}

fn parse_prom_response(body: &mut dyn Read) -> Result<Response> {
    let r: Response = decode_first_json(body).map_err(|e| anyhow!("failed to decode response: {e}"))?;
    match r.status.as_deref().unwrap_or_default() {
        "success" => Ok(r),
        "error" => {
            let (kind, error) = (r.error_type.unwrap_or_default(), r.error.unwrap_or_default());
            bail!("response error {}: {error}", Quoted(&kind))
        }
        status => bail!("unknown response status {}", Quoted(status)),
    }
}

impl Response {
    /// Passes the result type and the result to `parse`.
    fn into_result(self, parse: impl Fn(&str, &str) -> Result<Vec<Metric>>) -> Result<QueryResult> {
        let data = self.data.unwrap_or_default();
        let result = data.result.as_ref().map_or("", |r| r.get());
        let data = parse(data.result_type.as_deref().unwrap_or_default(), result)?;
        let series_fetched = self.stats.and_then(|s| s.series_fetched);
        let series_fetched = series_fetched
            .map(|n| n.parse().map_err(|e| anyhow!("failed to convert stats.seriesFetched to int: {e}")))
            .transpose()?;
        Ok(QueryResult { data, series_fetched, is_partial: self.is_partial })
    }
}

pub(super) fn parse_instant_response(body: &mut dyn Read) -> Result<QueryResult> {
    let r = parse_prom_response(body).context("failed to parse response")?;
    r.into_result(|result_type, result| match result_type {
        "vector" => unmarshal_instant(result).map_err(|e| anyhow!("unmarshal err {e:#}; \n {}", Quoted(result))),
        "scalar" => unmarshal_scalar(result),
        _ => bail!("unknown result type {}", Quoted(result_type)),
    })
}

pub(super) fn parse_range_response(body: &mut dyn Read) -> Result<QueryResult> {
    let r = parse_prom_response(body).context("failed to parse response")?;
    r.into_result(|result_type, result| match result_type {
        "matrix" => unmarshal_range(result),
        _ => bail!("unexpected result type {}; expected result type \"matrix\"", Quoted(result_type)),
    })
}

impl Client {
    pub(super) fn set_prometheus_instant_req_params(&self, r: &mut Request, query: &str, timestamp: Time) {
        self.push_prometheus_path(r, "/api/v1/query");
        let mut q = r.url.query();
        q.set("time", &timestamp.format(RFC3339));
        if !DISABLE_STEP_PARAM.get() {
            // The user-specified step wins over the evaluation interval.
            if let Some(d) = [self.query_step, self.evaluation_interval].into_iter().find(|d| !d.is_zero()) {
                q.set("step", &step(d));
            }
        }
        self.set_req_params(r, q, query);
    }

    pub(super) fn set_prometheus_range_req_params(&self, r: &mut Request, query: &str, start: Time, end: Time) {
        self.push_prometheus_path(r, "/api/v1/query_range");
        let mut q = r.url.query();
        q.add("start", &start.format(RFC3339));
        q.add("end", &end.format(RFC3339));
        if !self.evaluation_interval.is_zero() {
            q.set("step", &step(self.evaluation_interval));
        }
        self.set_req_params(r, q, query);
    }

    fn push_prometheus_path(&self, r: &mut Request, path: &str) {
        if self.append_type_prefix {
            r.url.path.push_str("/prometheus");
        }
        if !DISABLE_PATH_APPEND.get() {
            r.url.path.push_str(path);
        }
    }
}
