//! `lib/protoparser/vmimport`: the JSON line format of `/api/v1/import`.
pub mod stream;

use std::borrow::Cow;
use std::sync::{Arc, LazyLock};

use anyhow::{Context, Result, bail};
use esm_runtime::errorf;
use esm_runtime::metrics::{Counter, get_or_create_counter};

use super::rows::lines;
use crate::arena::recycle_vec;
use crate::fastjson::{Cache, Value};
use crate::protoparser::protoparserutil::Recycle;
use crate::quote_bytes as q;

/// A label of an imported series.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Tag<'a> {
    pub key: Cow<'a, [u8]>,
    pub value: Cow<'a, [u8]>,
}

/// One series with its samples, borrowed from [`Rows`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Row<'r, 'a> {
    pub tags: &'r [Tag<'a>],
    pub values: &'r [f64],
    pub timestamps: &'r [i64],
}

/// The rows of one block of lines. Reuse it with [`Rows::recycle`].
#[derive(Default)]
pub struct Rows<'a> {
    /// Where the tags and the samples of every row end.
    ends: Vec<(u32, u32)>,
    tags: Vec<Tag<'a>>,
    values: Vec<f64>,
    timestamps: Vec<i64>,
    json: Cache<'a>,
}

impl Recycle for Rows<'static> {
    fn recycle(&mut self) -> bool {
        // `Rows::recycle` has already dropped the arrays which grew too big.
        true
    }
}

static INVALID_LINES: LazyLock<Arc<Counter>> =
    LazyLock::new(|| get_or_create_counter("vm_rows_invalid_total{type=\"vmimport\"}"));
inventory::submit! { esm_runtime::metrics::Init(|| { LazyLock::force(&INVALID_LINES); }) }

impl<'a> Rows<'a> {
    /// Empties the arrays, so they can hold rows of another buffer.
    pub fn recycle<'b>(self) -> Rows<'b> {
        Rows {
            ends: recycle_vec(self.ends),
            tags: recycle_vec(self.tags),
            values: recycle_vec(self.values),
            timestamps: recycle_vec(self.timestamps),
            json: self.json.recycle(),
        }
    }

    pub fn len(&self) -> usize {
        self.ends.len()
    }

    pub fn is_empty(&self) -> bool {
        self.ends.is_empty()
    }

    /// The number of samples of all the rows.
    pub fn samples_len(&self) -> usize {
        self.timestamps.len()
    }

    pub fn iter(&self) -> impl ExactSizeIterator<Item = Row<'_, 'a>> {
        let mut start = (0, 0);
        self.ends.iter().map(move |&(tags, samples)| {
            let (tags, samples) = (tags as usize, samples as usize);
            let row = Row {
                tags: &self.tags[start.0..tags],
                values: &self.values[start.1..samples],
                timestamps: &self.timestamps[start.1..samples],
            };
            start = (tags, samples);
            row
        })
    }

    /// Parses JSON lines, replacing the current rows. Invalid lines are logged and skipped.
    pub fn unmarshal(&mut self, s: &'a [u8]) {
        self.ends.clear();
        self.tags.clear();
        self.values.clear();
        self.timestamps.clear();
        for line in lines(s).filter(|l| !l.is_empty()) {
            let (tags, samples) = (self.tags.len(), self.timestamps.len());
            match self.unmarshal_line(line) {
                Ok(()) => self.ends.push((self.tags.len() as u32, self.timestamps.len() as u32)),
                Err(e) => {
                    self.tags.truncate(tags);
                    self.values.truncate(samples);
                    self.timestamps.truncate(samples);
                    errorf!("skipping json line {} because of error: {:#}", q(line), e);
                    INVALID_LINES.inc();
                }
            }
        }
    }

    /// Appends the tags and the samples of a line.
    fn unmarshal_line(&mut self, line: &'a [u8]) -> Result<()> {
        let v = Value::parse_with(line, &mut self.json).context("cannot parse json line")?;
        let res = self.push_row(&v);
        self.json.reclaim(v);
        res
    }

    fn push_row(&mut self, v: &Value<'a>) -> Result<()> {
        let Some(Value::Object(metric)) = v.get("metric") else {
            bail!("missing `metric` object");
        };
        let tags_start = self.tags.len();
        // Non-string label values become empty.
        self.tags.extend(metric.iter().filter(|(k, _)| !k.is_empty()).map(|(k, v)| {
            let value = match v {
                Value::String(s) => s.clone(),
                _ => Cow::Borrowed(&b""[..]),
            };
            Tag { key: k.clone(), value }
        }));
        if self.tags.len() == tags_start {
            bail!("missing tags");
        }
        let array = |key: &str| v.get(key).and_then(|a| a.array().ok()).filter(|a| !a.is_empty());
        let Some(values) = array("values") else {
            bail!("missing `values` array");
        };
        for (i, v) in values.iter().enumerate() {
            let value = v.float64().or_else(|_| special_float64(v));
            self.values.push(value.with_context(|| format!("cannot unmarshal value at position {i}"))?);
        }
        let Some(timestamps) = array("timestamps") else {
            bail!("missing `timestamps` array");
        };
        for (i, v) in timestamps.iter().enumerate() {
            let ts = v.int64().with_context(|| format!("cannot unmarshal timestamp at position {i}"))?;
            self.timestamps.push(ts);
        }
        if timestamps.len() != values.len() {
            bail!(
                "`timestamps` array size must match `values` array size; got {}; want {}",
                timestamps.len(),
                values.len()
            );
        }
        Ok(())
    }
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

#[cfg(test)]
mod tests;
