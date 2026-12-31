//! `app/vmctl/influx`: reads time series from InfluxDB v1.
mod client;
mod parser;

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use anyhow::{Context, Result, anyhow, bail};
use esm_http::tls::TlsConfig;
use esm_runtime::gofmt::quote;

use crate::logf;
use client::{ChunkedReader, HttpClient, Query};
pub use parser::{LabelPair, Series};
use parser::{QueryValues, as_str, parse_date, parse_result, to_float64};

const DEFAULT_CHUNK_SIZE: i64 = 10_000;
/// The number of points in a chunk.
const FETCH_CHUNK_SIZE: i64 = 10_000;

/// The params of the [`Client`].
#[derive(Clone, Default)]
pub struct Config {
    pub addr: String,
    pub username: String,
    pub password: String,
    pub database: String,
    pub retention: String,
    pub chunk_size: i64,
    pub filter_series: String,
    pub filter_time_start: String,
    pub filter_time_end: String,
    pub tls_config: Arc<TlsConfig>,
}

/// Reads the series of a database.
#[derive(Default)]
pub struct Client {
    http: HttpClient,
    database: String,
    retention: String,
    chunk_size: i64,
    filter_series: String,
    filter_time: String,
}

fn time_filter(start: &str, end: &str) -> String {
    let conditions = [(">=", start), ("<=", end)];
    let conditions = conditions.iter().filter(|(_, t)| !t.is_empty()).map(|(op, t)| format!("time {op} '{t}'"));
    conditions.collect::<Vec<_>>().join(" and ")
}

impl Client {
    /// Checks that the database is available.
    pub fn new(cfg: Config) -> Result<Client> {
        let http = HttpClient::new(&cfg.addr, &cfg.username, &cfg.password, cfg.tls_config)
            .context("failed to establish conn")?;
        http.ping().context("ping failed")?;
        Ok(Client {
            http,
            database: cfg.database,
            retention: cfg.retention,
            chunk_size: if cfg.chunk_size < 1 { DEFAULT_CHUNK_SIZE } else { cfg.chunk_size },
            filter_time: time_filter(&cfg.filter_time_start, &cfg.filter_time_end),
            filter_series: cfg.filter_series,
        })
    }

    pub fn database(&self) -> &str {
        &self.database
    }

    /// Checks the existing data schema in influx by checking available (non-empty) tags, fields and measurements,
    /// which unique combination represents all possible time series existing in database.
    ///
    /// This reduces the load on influx by querying field of the exact time series at once, instead of fetching all the
    /// values over and over. The result may contain non-existing time series.
    pub fn explore(&self) -> Result<Vec<Series>> {
        logf!("Exploring scheme for database {:?}", self.database);
        let fields = self.fields_by_measurement().context("failed to get field keys")?;
        if fields.is_empty() {
            bail!("found no numeric fields for import in database {:?}", self.database);
        }
        let tags = self.get_measurement_tags().context("failed to get tags of measurements")?;
        let series = self.get_series().context("failed to get series")?;
        let mut result = Vec::new();
        for s in series {
            let Some(fields) = fields.get(&s.measurement) else {
                logf!("skip measurement {:?} since it has no fields", s.measurement);
                continue;
            };
            let empty_tags = get_empty_tags(tags.get(&s.measurement), &s.label_pairs);
            result.extend(fields.iter().map(|field| Series {
                field: field.clone(),
                empty_tags: empty_tags.clone(),
                ..s.clone()
            }));
        }
        Ok(result)
    }

    /// Performs SELECT request to fetch datapoints for particular field.
    pub fn fetch_data_points(&self, s: &Series) -> Result<ChunkedResponse> {
        let query = self.query(s.fetch_query(&self.filter_time), FETCH_CHUNK_SIZE);
        let chunks = self.http.query_as_chunk(&query).with_context(|| format!("query {:?} err", query.command))?;
        Ok(ChunkedResponse { chunks, command: query.command, field: s.field.clone() })
    }

    fn query(&self, command: String, chunk_size: i64) -> Query {
        let (database, retention_policy) = (self.database.clone(), self.retention.clone());
        Query { command, database, retention_policy, chunk_size }
    }

    /// Returns the numeric fields of the measurements.
    fn fields_by_measurement(&self) -> Result<HashMap<String, Vec<String>>> {
        let q = self.query("show field keys".to_owned(), 0);
        logf!("fetching fields: {q}");
        let mask = |e| self.http.masker.mask_error(e);
        let values = self
            .http
            .query(&q)
            .and_then(|results| results.into_iter().next().ok_or_else(|| anyhow!("query returned 0 results")))
            .and_then(|r| parse_result(r).map_err(mask))
            .with_context(|| format!("error while executing query {:?}", q.command))?;
        let (mut total, mut skipped) = (0, 0);
        let mut result = HashMap::new();
        for QueryValues { name, values } in values {
            let column = |name: &str| values.get(name).map_or(&[][..], Vec::as_slice);
            let mut numeric = Vec::new();
            for (field, field_type) in column("fieldKey").iter().zip(column("fieldType")) {
                if as_str(field_type).map_err(mask)? == "string" {
                    skipped += 1;
                } else {
                    numeric.push(as_str(field).map_err(mask)?.to_owned());
                    total += 1;
                }
            }
            result.insert(name, numeric);
        }
        if skipped > 0 {
            logf!("found {total} fields; skipped {skipped} non-numeric fields");
        } else {
            logf!("found {total} fields");
        }
        Ok(result)
    }

    /// Calls `f` for the values in all the chunks of the response.
    fn for_each_chunk(&self, q: &Query, mut f: impl FnMut(QueryValues) -> Result<()>) -> Result<()> {
        let mask = |e| self.http.masker.mask_error(e);
        let mut chunks =
            self.http.query_as_chunk(q).with_context(|| format!("error while executing query {:?}", q.command))?;
        while let Some(response) = chunks.next_response()? {
            let results = response
                .into_results()
                .map_err(mask)
                .with_context(|| format!("response error for query {:?}", q.command))?;
            let Some(first) = results.into_iter().next() else {
                bail!("query {:?} returned 0 results", q.command);
            };
            parse_result(first).and_then(|qvs| qvs.into_iter().try_for_each(&mut f)).map_err(mask)?;
        }
        Ok(())
    }

    fn get_series(&self) -> Result<Vec<Series>> {
        let q = self.query(self.get_series_command(), self.chunk_size);
        logf!("fetching series: {q}");
        let mut result = Vec::new();
        self.for_each_chunk(&q, |qv| {
            for key in qv.values.get("key").into_iter().flatten() {
                result.push(Series::unmarshal(as_str(key)?)?);
            }
            Ok(())
        })?;
        logf!("found {} series", result.len());
        Ok(result)
    }

    fn get_series_command(&self) -> String {
        let mut command = "show series".to_owned();
        if !self.filter_series.is_empty() {
            command = format!("{command} {}", self.filter_series);
        }
        if !self.filter_time.is_empty() {
            let join = if command.to_lowercase().contains(" where ") { "AND" } else { "where" };
            command = format!("{command} {join} {}", self.filter_time);
        }
        command
    }

    /// Returns the tags of the measurements.
    fn get_measurement_tags(&self) -> Result<HashMap<String, BTreeSet<String>>> {
        let q = self.query("show tag keys".to_owned(), self.chunk_size);
        logf!("fetching tag keys: {q}");
        let mut tags_count = 0;
        let mut result: HashMap<String, BTreeSet<String>> = HashMap::new();
        self.for_each_chunk(&q, |qv| {
            let tags = result.entry(qv.name).or_default();
            for key in qv.values.get("tagKey").into_iter().flatten() {
                tags.insert(as_str(key)?.to_owned());
                tags_count += 1;
            }
            Ok(())
        })?;
        logf!("found {tags_count} tag(s) for {} measurements", result.len());
        Ok(result)
    }
}

/// Returns the tags of a measurement which are missing in a specific series.
fn get_empty_tags(tags: Option<&BTreeSet<String>>, label_pairs: &[LabelPair]) -> Vec<String> {
    let is_missing = |tag: &&String| !label_pairs.iter().any(|p| p.name == **tag);
    tags.into_iter().flatten().filter(is_missing).cloned().collect()
}

/// The points of a series. They are read in chunks for better memory usage control while iterating over huge series.
pub struct ChunkedResponse {
    chunks: ChunkedReader,
    command: String,
    field: String,
}

impl ChunkedResponse {
    /// Reads the timestamps and the values of the next chunk. Returns `None` after the last one.
    pub fn next(&mut self) -> Result<Option<(Vec<i64>, Vec<f64>)>> {
        let Some(response) = self.chunks.next_response()? else { return Ok(None) };
        let mask = |e| self.chunks.masker.mask_error(e);
        let mut results =
            response.into_results().map_err(mask).with_context(|| format!("response error for {}", self.command))?;
        if results.len() != 1 {
            bail!("unexpected number of results in response: {}", results.len());
        }
        let Some(first) = parse_result(results.remove(0)).map_err(mask)?.into_iter().next() else {
            return Ok(Some((Vec::new(), Vec::new())));
        };
        let column = |name: &str| {
            let values = first.values.get(name);
            values.ok_or_else(|| anyhow!("response doesn't contain field {}", quote(name)))
        };
        let (times, values) = (column("time")?, column(&self.field)?);
        let values = values.iter().map(|v| {
            to_float64(v)
                .map_err(mask)
                .with_context(|| format!("failed to convert value {}.0 to float64", quote(&self.field)))
        });
        let values = values.collect::<Result<Vec<f64>>>()?;
        let timestamps = times.iter().map(|t| as_str(t).and_then(parse_date).map_err(mask));
        let timestamps = timestamps.collect::<Result<Vec<i64>>>()?;
        if timestamps.len() != values.len() {
            // Go panics or drops samples here.
            bail!("got {} timestamps for {} values", timestamps.len(), values.len());
        }
        Ok(Some((timestamps, values)))
    }
}

#[cfg(test)]
mod tests;
