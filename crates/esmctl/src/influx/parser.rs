//! Parsing of series keys and of query results.
use std::collections::HashMap;

use anyhow::{Context, Result, anyhow, bail};
use esm_runtime::gofmt::quote;
use serde_json::Value;

use super::client::QueryResult;
use crate::gotime::Time;

/// Holds the time series.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Series {
    pub measurement: String,
    pub field: String,
    pub label_pairs: Vec<LabelPair>,
    /// The tags of the measurement whose value must be empty.
    pub empty_tags: Vec<String>,
}

/// The key-value record of time series label.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LabelPair {
    pub name: String,
    pub value: String,
}

/// The values of a row by the names of the columns.
pub struct QueryValues {
    pub name: String,
    pub values: HashMap<String, Vec<Value>>,
}

pub fn parse_result(r: QueryResult) -> Result<Vec<QueryValues>> {
    if !r.error.is_empty() {
        bail!("result error: {}", r.error);
    }
    let rows = r.series.into_iter().map(|row| {
        let mut values: HashMap<String, Vec<Value>> = HashMap::new();
        for value in row.values {
            if value.len() > row.columns.len() {
                bail!("got {} values for {} columns of {:?}", value.len(), row.columns.len(), row.name);
            }
            for (column, v) in row.columns.iter().zip(value) {
                match values.get_mut(column) {
                    Some(values) => values.push(v),
                    None => _ = values.insert(column.clone(), vec![v]),
                }
            }
        }
        Ok(QueryValues { name: row.name, values })
    });
    rows.collect()
}

/// Go panics for other types.
pub fn as_str(v: &Value) -> Result<&str> {
    v.as_str().ok_or_else(|| anyhow!("unexpected value {v}; expecting a string"))
}

pub fn to_float64(v: &Value) -> Result<f64> {
    match v {
        Value::Number(n) => n.as_f64().ok_or_else(|| anyhow!("cannot convert {n} to float64")),
        Value::String(s) => s.parse().map_err(|_| anyhow!("strconv.ParseFloat: parsing {}: invalid syntax", quote(s))),
        Value::Bool(b) => Ok(if *b { 1.0 } else { 0.0 }),
        Value::Null => bail!("unexpected value type <nil>"),
        _ => bail!("unexpected value type {v}"),
    }
}

/// Returns Unix milliseconds.
pub fn parse_date(s: &str) -> Result<i64> {
    let t = Time::parse_rfc3339(s).with_context(|| format!("cannot parse {}", quote(s)))?;
    Ok(t.unix_millis_truncated())
}

fn escape_value(s: &str) -> String {
    s.replace('\\', "\\\\").replace('\'', "\\'")
}

impl Series {
    pub fn fetch_query(&self, time_filter: &str) -> String {
        let tags = self.label_pairs.iter().map(|p| format!("{}::tag='{}'", quote(&p.name), escape_value(&p.value)));
        let empty_tags = self.empty_tags.iter().map(|label| format!("{}::tag=''", quote(label)));
        let time_filter = Some(time_filter.to_owned()).filter(|f| !f.is_empty());
        let conditions: Vec<String> = tags.chain(empty_tags).chain(time_filter).collect();
        let query = format!("select {} from {}", quote(&self.field), quote(&self.measurement));
        if conditions.is_empty() { query } else { format!("{query} where {}", conditions.join(" and ")) }
    }

    /// Parses a series key such as `cpu,host=localhost`.
    pub fn unmarshal(key: &str) -> Result<Series> {
        let (measurement, tags) = match next_unescaped_char(key, b',') {
            None => (key, None),
            Some(n) => (&key[..n], Some(&key[n + 1..])),
        };
        let label_pairs = tags.map(unmarshal_tags).transpose().context("failed to unmarhsal tags")?;
        Ok(Series {
            measurement: unescape_tag_value(measurement),
            label_pairs: label_pairs.unwrap_or_default(),
            ..Series::default()
        })
    }
}

fn unmarshal_tags(mut s: &str) -> Result<Vec<LabelPair>> {
    let mut result = Vec::new();
    loop {
        let n = next_unescaped_char(s, b',');
        let pair = LabelPair::unmarshal(&s[..n.unwrap_or(s.len())])?;
        let is_empty = pair.name.is_empty() || pair.value.is_empty();
        if !is_empty {
            result.push(pair);
        }
        match n {
            Some(n) => s = &s[n + 1..],
            // As in Go, an empty tag at the end discards all of them.
            None if is_empty => return Ok(Vec::new()),
            None => return Ok(result),
        }
    }
}

impl LabelPair {
    fn unmarshal(s: &str) -> Result<LabelPair> {
        let Some(n) = next_unescaped_char(s, b'=') else { bail!("missing tag value for {}", quote(s)) };
        Ok(LabelPair { name: unescape_tag_value(&s[..n]), value: unescape_tag_value(&s[n + 1..]) })
    }
}

fn unescape_tag_value(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some(c @ (' ' | ',' | '=' | '\\')) => out.push(c),
            Some(c) => out.extend(['\\', c]),
            None => out.push('\\'),
        }
    }
    out
}

/// The position of the first `ch` which isn't preceded by an odd number of backslashes.
fn next_unescaped_char(s: &str, ch: u8) -> Option<usize> {
    let mut is_escaped = false;
    for (i, &b) in s.as_bytes().iter().enumerate() {
        if b == ch && !is_escaped {
            return Some(i);
        }
        is_escaped = b == b'\\' && !is_escaped;
    }
    None
}
