//! Graphite's `/render`.
use std::collections::BTreeMap;
use std::io::Read;

use anyhow::{Result, anyhow};
use esm_http::client::Request;
use esm_http::url::Values;
use serde::Deserialize;

use super::client::{Client, decode_first_json};
use super::{Label, Metric, QueryResult};
use crate::esmalertutil::add_params;

pub(super) const GRAPHITE_PATH: &str = "/render";
pub(super) const GRAPHITE_PREFIX: &str = "/graphite";

#[derive(Deserialize)]
struct Target {
    #[serde(default)]
    tags: Option<BTreeMap<String, String>>,
    /// Pairs of a value and a timestamp.
    #[serde(default)]
    datapoints: Option<Vec<Vec<Option<f64>>>>,
}

/// Only the last value of each target is taken.
fn to_metric(target: Target) -> Option<Metric> {
    let last = target.datapoints?.pop()?;
    let number = |i: usize| last.get(i).copied().flatten().unwrap_or(0.0);
    let labels = target.tags.unwrap_or_default().into_iter().map(|(k, v)| Label::new(k, v)).collect();
    Some(Metric { labels, timestamps: vec![number(1) as i64], values: vec![number(0)] })
}

pub(super) fn parse_response(body: &mut dyn Read) -> Result<QueryResult> {
    let targets: Option<Vec<Target>> =
        decode_first_json(body).map_err(|e| anyhow!("error parsing graphite metrics: {e}"))?;
    let data = targets.unwrap_or_default().into_iter().filter_map(to_metric).collect();
    Ok(QueryResult { data, ..QueryResult::default() })
}

impl Client {
    pub(super) fn set_graphite_req_params(&self, r: &mut Request, query: &str) {
        if self.append_type_prefix {
            r.url.path.push_str(GRAPHITE_PREFIX);
        }
        r.url.path.push_str(GRAPHITE_PATH);
        let mut q: Values = r.url.query();
        q.set("from", "-5min");
        q.set("format", "json");
        q.set("target", query);
        q.set("until", "now");
        add_params(&mut q, &self.extra_params);
        r.url.raw_query = q.encode();
    }
}
