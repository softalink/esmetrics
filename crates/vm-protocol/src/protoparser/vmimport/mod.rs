//! `lib/protoparser/vmimport`: the JSON line format of `/api/v1/import`.
pub mod stream;

use std::sync::{Arc, LazyLock};

use anyhow::{Context, Result, bail};
use vm_runtime::errorf;
use vm_runtime::metrics::{Counter, get_or_create_counter};

use super::rows::lines;
use crate::fastjson::Value;
use crate::quote_bytes as q;

/// A label of an imported series.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Tag {
    pub key: Vec<u8>,
    pub value: Vec<u8>,
}

/// One series with its samples.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Row {
    pub tags: Vec<Tag>,
    pub values: Vec<f64>,
    pub timestamps: Vec<i64>,
}

static INVALID_LINES: LazyLock<Arc<Counter>> =
    LazyLock::new(|| get_or_create_counter("vm_rows_invalid_total{type=\"vmimport\"}"));
inventory::submit! { vm_runtime::metrics::Init(|| { LazyLock::force(&INVALID_LINES); }) }

/// Parses JSON lines. Invalid lines are logged and skipped.
pub fn unmarshal_rows(s: &[u8]) -> Vec<Row> {
    lines(s)
        .filter(|l| !l.is_empty())
        .filter_map(|line| match unmarshal_row(line) {
            Ok(row) => Some(row),
            Err(e) => {
                errorf!("skipping json line {} because of error: {:#}", q(line), e);
                INVALID_LINES.inc();
                None
            }
        })
        .collect()
}

fn special_float64(v: &Value) -> Result<f64> {
    let nan = f64::from_bits(0x7FF8_0000_0000_0001);
    match v {
        Value::Null => Ok(nan),
        Value::String(b) => {
            let (minus, s) = b.strip_prefix(b"-").map_or((false, &b[..]), |s| (true, s));
            match s {
                b"infinity" | b"Infinity" | b"Inf" | b"inf" => {
                    Ok(if minus { f64::NEG_INFINITY } else { f64::INFINITY })
                }
                b"null" | b"Null" | b"nan" | b"NaN" => Ok(nan),
                _ => bail!("unsupported string: {}", q(s)),
            }
        }
        _ => bail!("unsupported value type: {}; value={}", v.type_name(), q(v.to_string().as_bytes())),
    }
}

fn unmarshal_row(line: &[u8]) -> Result<Row> {
    let v = Value::parse(line).context("cannot parse json line")?;
    let Some(Value::Object(metric)) = v.get("metric") else {
        bail!("missing `metric` object");
    };
    // Non-string label values become empty.
    let tags: Vec<Tag> = metric
        .iter()
        .filter(|(k, _)| !k.is_empty())
        .map(|(k, v)| Tag { key: k.to_vec(), value: v.string_bytes().unwrap_or_default().to_vec() })
        .collect();
    if tags.is_empty() {
        bail!("missing tags");
    }
    let array = |key: &str| v.get(key).and_then(|a| a.array().ok()).filter(|a| !a.is_empty());
    let Some(values) = array("values") else {
        bail!("missing `values` array");
    };
    let values = values
        .iter()
        .enumerate()
        .map(|(i, v)| {
            v.float64()
                .or_else(|_| special_float64(v))
                .with_context(|| format!("cannot unmarshal value at position {i}"))
        })
        .collect::<Result<Vec<_>>>()?;
    let Some(timestamps) = array("timestamps") else {
        bail!("missing `timestamps` array");
    };
    let timestamps = timestamps
        .iter()
        .enumerate()
        .map(|(i, v)| v.int64().with_context(|| format!("cannot unmarshal timestamp at position {i}")))
        .collect::<Result<Vec<_>>>()?;
    if timestamps.len() != values.len() {
        bail!(
            "`timestamps` array size must match `values` array size; got {}; want {}",
            timestamps.len(),
            values.len()
        );
    }
    Ok(Row { tags, values, timestamps })
}

#[cfg(test)]
mod tests;
