//! `lib/protoparser/newrelic`: NewRelic infrastructure agent events.
pub mod stream;

use crate::protoparser::go_int64;
use anyhow::{Context, Result};

use crate::fastfloat;
use crate::fastjson::Value;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Tag {
    pub key: Vec<u8>,
    pub value: Vec<u8>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Sample {
    pub name: Vec<u8>,
    pub value: f64,
}

/// One event.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Row {
    pub tags: Vec<Tag>,
    pub samples: Vec<Sample>,
    /// Milliseconds.
    pub timestamp: i64,
}

/// Parses an array of `MetricPost` objects.
///
/// See <https://docs.newrelic.com/docs/infrastructure/manage-your-data/data-instrumentation/default-infrastructure-monitoring-data/>
pub fn unmarshal_rows(b: &[u8]) -> Result<Vec<Row>> {
    let v = Value::parse(b)?;
    let posts = v.array().context("cannot find the top-level array of MetricPost objects")?;
    let mut rows = Vec::new();
    for post in posts {
        let o = post.object().context("cannot find MetricPost object")?;
        for (_, events) in o.iter().filter(|(k, _)| **k == *b"Events") {
            events
                .array()
                .context("cannot find Events array in MetricPost object")
                .and_then(|events| {
                    for e in events {
                        let event = e.object().context("cannot find EventObject")?;
                        rows.push(unmarshal_row(event).context("cannot unmarshal EventObject")?);
                    }
                    Ok(())
                })
                .context("cannot parse MetricPost object")?;
        }
    }
    Ok(rows)
}

fn unmarshal_row(o: &[(std::borrow::Cow<'_, [u8]>, Value<'_>)]) -> Result<Row> {
    let mut row = Row::default();
    for (k, v) in o.iter().filter(|(k, _)| !k.is_empty()) {
        match v {
            Value::String(s) if !s.is_empty() => row.tags.push(Tag { key: k.to_vec(), value: s.to_vec() }),
            Value::Number(n) if **k == *b"timestamp" => {
                let mut ts = fastfloat::parse(n).context("cannot parse `timestamp` field")?;
                // Small values are seconds.
                if ts < (1u64 << 32) as f64 {
                    ts *= 1000.0;
                }
                row.timestamp = go_int64(ts);
            }
            Value::Number(n) => row.samples.push(Sample { name: k.to_vec(), value: fastfloat::parse_best_effort(n) }),
            _ => {}
        }
    }
    Ok(row)
}

#[cfg(test)]
mod tests;
