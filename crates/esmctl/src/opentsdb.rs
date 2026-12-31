//! `app/vmctl/opentsdb`: reads time series from OpenTSDB.
mod parser;

use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use esm_http::client::{Client as HttpClient, Transport};
use esm_runtime::{clock, redact};
use serde::Deserialize;
use serde::de::DeserializeOwned;

use crate::json::null_to_default;
use crate::logf;
use crate::secrets::Masker;
use parser::{convert_retention, modify_data};

const SECS_PER_DAY: i64 = 24 * 60 * 60;

/// What to query for, for example `sum-1m-avg:1h:30d`.
///
/// OpenTSDB has two levels of aggregation. First, we aggregate any un-mentioned tags into the last result. Second, we
/// aggregate into buckets over time. This builds the param `m=<first_order>:<agg_time>-<second_order>-none:`.
#[derive(Clone, Debug, Default)]
pub struct Retention {
    pub meta: RetentionMeta,
    /// The ranges to query, as offsets from now.
    pub query_ranges: Vec<TimeRange>,
}

/// A [`Retention`] without its ranges.
#[derive(Clone, Debug, Default)]
pub struct RetentionMeta {
    pub first_order: String,
    pub second_order: String,
    pub agg_time: String,
}

/// A time range to query.
#[derive(Clone, Copy, Debug)]
pub struct TimeRange {
    pub start: i64,
    pub end: i64,
}

// The formats are those of `%v` in Go.
impl fmt::Display for RetentionMeta {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{{{} {} {}}}", self.first_order, self.second_order, self.agg_time)
    }
}

impl fmt::Display for TimeRange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{{{} {}}}", self.start, self.end)
    }
}

/// A series without its data.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Meta {
    #[serde(deserialize_with = "null_to_default")]
    pub metric: String,
    #[serde(deserialize_with = "null_to_default")]
    pub tags: BTreeMap<String, String>,
}

impl fmt::Display for Meta {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let tags: Vec<String> = self.tags.iter().map(|(name, value)| format!("{name}:{value}")).collect();
        write!(f, "{{{} map[{}]}}", self.metric, tags.join(" "))
    }
}

/// The response of the lookup of series.
#[derive(Default, Deserialize)]
#[serde(default)]
struct MetaResults {
    #[serde(deserialize_with = "null_to_default")]
    results: Vec<Meta>,
}

/// A single series in OpenTSDB's returned format.
#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct OtsdbMetric {
    #[serde(deserialize_with = "null_to_default")]
    metric: String,
    #[serde(deserialize_with = "null_to_default")]
    tags: BTreeMap<String, String>,
    #[serde(deserialize_with = "null_to_default")]
    aggregate_tags: Vec<String>,
    #[serde(deserialize_with = "null_to_default")]
    dps: BTreeMap<i64, Option<f64>>,
}

/// `json.Unmarshal`
fn decode<T: Default + DeserializeOwned>(data: &[u8]) -> serde_json::Result<T> {
    Ok(serde_json::from_str::<Option<T>>(&String::from_utf8_lossy(data))?.unwrap_or_default())
}

/// The time series data in VictoriaMetrics format.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Metric {
    pub metric: String,
    pub tags: BTreeMap<String, String>,
    pub timestamps: Vec<i64>,
    pub values: Vec<f64>,
}

/// The params of the [`Client`].
pub struct Config {
    pub addr: String,
    /// The meta query limit for series returned.
    pub limit: i64,
    /// In days.
    pub offset: i64,
    pub hard_ts: i64,
    pub retentions: Vec<String>,
    pub filters: Vec<String>,
    pub normalize: bool,
    pub msecs_time: bool,
    pub transport: Transport,
}

/// Holds general config about how queries should be performed.
pub struct Client {
    pub addr: String,
    pub limit: i64,
    pub retentions: Vec<Retention>,
    pub filters: Vec<String>,
    pub hard_ts: i64,
    normalize: bool,
    msecs_time: bool,
    client: HttpClient,
    masker: Masker,
}

impl Client {
    pub fn new(cfg: Config) -> Result<Client> {
        let (now, units_per_sec) =
            if cfg.msecs_time { (clock::now_millis(), 1000) } else { (clock::now_millis().div_euclid(1000), 1) };
        // The number of days to step back before starting to scan for data.
        let offset = cfg.offset.saturating_mul(SECS_PER_DAY).saturating_mul(units_per_sec);
        let start = if cfg.hard_ts > 0 { cfg.hard_ts } else { now.saturating_sub(offset.max(0)) };
        logf!("Will collect data starting at TS {start}");
        let retentions = cfg.retentions.iter().map(|r| {
            convert_retention(r, offset, cfg.msecs_time).with_context(|| format!("couldn't parse retention {r:?} :"))
        });
        Ok(Client {
            retentions: retentions.collect::<Result<_>>()?,
            masker: Masker::new(&cfg.addr, "", "", "", ""),
            addr: cfg.addr.trim_matches('/').to_owned(),
            limit: cfg.limit,
            filters: cfg.filters,
            hard_ts: cfg.hard_ts,
            normalize: cfg.normalize,
            msecs_time: cfg.msecs_time,
            client: HttpClient::new(Arc::new(cfg.transport)),
        })
    }

    fn get<T: Default + DeserializeOwned>(&self, url: &str, what: &str) -> Result<T> {
        let shown = redact::url(url);
        let response = self.client.get(url).with_context(|| format!("failed to send GET request to {shown:?}"))?;
        if response.status != 200 {
            // Go also dumps the internals of the response.
            bail!("bad return from OpenTSDB: {}", response.status);
        }
        let body = response.bytes().with_context(|| format!("could not retrieve {what} data from {shown:?}"))?;
        decode(&body)
            .map_err(|e| self.masker.mask_error(e.into()))
            .with_context(|| format!("failed to read response from {shown:?}"))
    }

    /// Discovers the metrics for the given filter,
    /// e.g. `/api/suggest?type=metrics&q=system&max=100000`
    pub fn find_metrics(&self, url: &str) -> Result<Vec<String>> {
        self.get(url, "metric")
    }

    /// Discovers all series associated with a metric,
    /// e.g. `/api/search/lookup?m=system.load5&limit=1000000`
    pub fn find_series(&self, metric: &str) -> Result<Vec<Meta>> {
        let url = format!("{}/api/search/lookup?m={metric}&limit={}", self.addr, self.limit);
        Ok(self.get::<MetaResults>(&url, "series")?.results)
    }

    /// Retrieves data for a series at a specified time range,
    /// e.g. `/api/query?start=1&end=200&m=sum:1m-avg-none:system.load5{host=host1}`
    ///
    /// Bad responses don't end the migration: they are logged, and there is no data.
    pub fn get_data(&self, series: &Meta, rt: &RetentionMeta, start: i64, end: i64) -> Result<Metric> {
        let tags: Vec<String> = series.tags.iter().map(|(name, value)| format!("{name}={value}")).collect();
        let RetentionMeta { first_order, second_order, agg_time } = rt;
        let policy = format!("{first_order}:{agg_time}-{second_order}-none");
        let (addr, metric, tags) = (&self.addr, &series.metric, tags.join(","));
        let url = format!("{addr}/api/query?start={start}&end={end}&m={policy}:{metric}{{{tags}}}");
        let shown = redact::url(&url);
        let response = self.client.get(&url).with_context(|| format!("failed to send GET request to {shown:?}"))?;
        if response.status != 200 {
            logf!("bad response code from OpenTSDB query {} for {shown:?}...skipping", response.status);
            return Ok(Metric::default());
        }
        let Ok(body) = response.bytes() else {
            logf!("couldn't read response body from OpenTSDB query...skipping");
            return Ok(Metric::default());
        };
        let Ok(output) = decode(&body) else {
            logf!("couldn't marshall response body from OpenTSDB query ({})...skipping", self.masker.mask(&body));
            return Ok(Metric::default());
        };
        self.convert_response(output, &shown)
    }

    /// `url` is shown in errors.
    fn convert_response(&self, mut output: Vec<OtsdbMetric>, url: &str) -> Result<Metric> {
        if output.len() > 1 {
            bail!("unexpected number of series returned: {} for query {url:?}; expected 1", output.len());
        }
        let Some(series) = output.pop() else { return Ok(Metric::default()) };
        // Data is migrated without transformations, so aggregate tags could mean that series are dropped on the floor.
        if !series.aggregate_tags.is_empty() {
            let tags = series.aggregate_tags.join(" ");
            bail!("aggregate tags [{tags}] present in response for query {url:?}; series may be suppressed");
        }
        let units_per_msec = if self.msecs_time { 1 } else { 1000 };
        let data = Metric {
            metric: series.metric,
            tags: series.tags,
            timestamps: series.dps.keys().map(|t| t.saturating_mul(units_per_msec)).collect(),
            values: series.dps.into_values().map(Option::unwrap_or_default).collect(),
        };
        modify_data(data, self.normalize).with_context(|| format!("failed to convert metric data for query {url:?}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Go doesn't distinguish `null` from missing values, and replaces invalid UTF-8.
    #[test]
    fn decodes_json_like_go() {
        let output: Vec<OtsdbMetric> =
            decode(b"[{\"metric\":\"a\xff\",\"tags\":null,\"dps\":{\"5\":null,\"-1\":2.5}}]").unwrap();
        assert_eq!(output[0].metric, "a\u{fffd}");
        assert_eq!(output[0].dps, BTreeMap::from([(-1, Some(2.5)), (5, None)]));
        assert!(decode::<MetaResults>(b"null").unwrap().results.is_empty());
        assert_eq!(decode::<Vec<String>>(b"null").unwrap(), Vec::<String>::new());
        assert!(decode::<MetaResults>(b"{} {}").is_err());
    }
}
