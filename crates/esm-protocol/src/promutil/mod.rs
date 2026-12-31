//! `lib/promutil`: label sets, durations and the labels compressor.
mod labels_compressor;

use std::borrow::Cow;

use anyhow::{Result, anyhow, bail};
use esm_runtime::panicf;

pub use labels_compressor::LabelsCompressor;

use crate::goyaml::{self, Node};
use crate::prompb::Label;
use crate::protoparser::prometheus::Rows;
use crate::quote_bytes;

/// A set of labels.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Labels<'a> {
    pub labels: Vec<Label<'a>>,
}

impl<'a> Labels<'a> {
    pub fn new(capacity: usize) -> Self {
        Self { labels: Vec::with_capacity(capacity) }
    }

    /// Sorted labels from name and value pairs.
    pub fn from_map<K: AsRef<[u8]>, V: AsRef<[u8]>>(m: impl IntoIterator<Item = (K, V)>) -> Labels<'static> {
        let labels = m.into_iter().map(|(k, v)| Label::owned(k.as_ref(), v.as_ref())).collect();
        let mut x = Labels { labels };
        x.sort();
        x
    }

    pub fn len(&self) -> usize {
        self.labels.len()
    }

    pub fn is_empty(&self) -> bool {
        self.labels.is_empty()
    }

    pub fn reset(&mut self) {
        self.labels.clear();
    }

    /// Sorts by label name. The sort is stable, so it is also Go's `SortStable`.
    pub fn sort(&mut self) {
        self.labels.sort_by(|a, b| a.name.cmp(&b.name));
    }

    pub fn add(&mut self, name: impl AsRef<[u8]>, value: impl AsRef<[u8]>) {
        self.labels.push(Label::owned(name.as_ref(), value.as_ref()));
    }

    pub fn add_from(&mut self, src: &Labels<'a>) {
        self.labels.extend_from_slice(&src.labels);
    }

    /// The value of the label `name`, empty if there is none.
    pub fn get(&self, name: impl AsRef<[u8]>) -> &[u8] {
        let name = name.as_ref();
        self.labels.iter().find(|l| *l.name == *name).map_or(b"", |l| &l.value)
    }

    pub fn set(&mut self, name: impl AsRef<[u8]>, value: impl AsRef<[u8]>) {
        let (name, value) = (name.as_ref(), value.as_ref());
        if name.is_empty() || value.is_empty() {
            return;
        }
        match self.labels.iter_mut().find(|l| *l.name == *name) {
            Some(l) => l.value = Cow::Owned(value.to_vec()),
            None => self.add(name, value),
        }
    }

    /// Keeps the last of the labels with the same name.
    pub fn remove_duplicates(&mut self) {
        self.sort();
        self.labels.dedup_by(|next, kept| {
            let same = next.name == kept.name;
            if same {
                std::mem::swap(next, kept);
            }
            same
        });
    }

    pub fn remove_meta_labels(&mut self) {
        self.labels.retain(|l| !l.name.starts_with(b"__meta_"));
    }

    pub fn remove_labels_with_double_underscore_prefix(&mut self) {
        self.labels.retain(|l| !l.name.starts_with(b"__"));
    }

    /// Parses `metric{name="value",...}`; either part may be omitted.
    pub fn from_string(metric_with_labels: &str) -> Result<Labels<'static>> {
        let strip_dummy_metric = metric_with_labels.starts_with('{');
        let dummy = if strip_dummy_metric { "dummy_metric" } else { "" };
        let s = format!("{dummy}{metric_with_labels} 123");
        let mut scratch = Vec::new();
        let mut rows = Rows::default();
        let err = std::cell::RefCell::new(None);
        rows.unmarshal_with_err_logger(
            s.as_bytes(),
            &mut scratch,
            Some(&|msg: &str| *err.borrow_mut() = Some(anyhow!("error during metric parse: {msg}"))),
        );
        if let Some(e) = err.borrow_mut().take() {
            return Err(e);
        }
        let mut it = rows.iter();
        let (Some(row), 1) = (it.next(), rows.len()) else {
            bail!("unexpected number of rows parsed; got {}; want 1", rows.len());
        };
        let mut x = Labels::default();
        if !strip_dummy_metric {
            x.add("__name__", row.metric);
        }
        for tag in row.tags {
            x.add(tag.key, tag.value);
        }
        Ok(x)
    }

    /// [`Labels::from_string`] for strings known to be valid.
    pub fn must_from_string(metric_with_labels: &str) -> Labels<'static> {
        match Self::from_string(metric_with_labels) {
            Ok(x) => x,
            Err(e) => panicf!("BUG: cannot parse {}: {:#}", quote_bytes(metric_with_labels.as_bytes()), e),
        }
    }

    fn lossy_map(&self) -> std::collections::BTreeMap<String, String> {
        let s = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
        self.labels.iter().map(|l| (s(&l.name), s(&l.value))).collect()
    }

    /// The YAML form, a map sorted by name.
    pub fn to_yaml(&self) -> String {
        let m = self.lossy_map();
        if m.is_empty() {
            return "{}\n".to_owned();
        }
        m.iter().map(|(k, v)| format!("{}: {}\n", goyaml::scalar(k, false), goyaml::scalar(v, false))).collect()
    }

    pub fn from_yaml(data: &[u8]) -> Result<Labels<'static>> {
        Self::from_yaml_node(&goyaml::parse(data)?)
    }

    pub(crate) fn from_yaml_node(node: &Node) -> Result<Labels<'static>> {
        Ok(Labels::from_map(node.as_string_map()?))
    }

    pub fn to_json(&self) -> String {
        let items: Vec<String> =
            self.lossy_map().iter().map(|(k, v)| format!("{}:{}", json_string(k), json_string(v))).collect();
        format!("{{{}}}", items.join(","))
    }

    pub fn from_json(data: &[u8]) -> Result<Labels<'static>> {
        let m: serde_json::Value = serde_json::from_slice(data)?;
        let m = match m {
            serde_json::Value::Null => Default::default(),
            serde_json::Value::Object(m) => m,
            _ => bail!("json: cannot unmarshal into map[string]string"),
        };
        let pairs: Result<Vec<(String, String)>> = m
            .into_iter()
            .map(|(k, v)| match v {
                serde_json::Value::String(v) => Ok((k, v)),
                serde_json::Value::Null => Ok((k, String::new())),
                _ => bail!("json: cannot unmarshal into map[string]string"),
            })
            .collect();
        Ok(Labels::from_map(pairs?))
    }
}

impl std::fmt::Display for Labels<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let items: Vec<String> = self
            .labels
            .iter()
            .map(|l| format!("{}={}", String::from_utf8_lossy(&l.name), quote_bytes(&l.value)))
            .collect();
        write!(f, "{{{}}}", items.join(","))
    }
}

/// Encodes a string as Go's `json.Marshal` does.
pub(crate) fn json_string(s: &str) -> String {
    let encoded = serde_json::Value::String(s.to_owned()).to_string();
    encoded
        .replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('&', "\\u0026")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029")
}

/// A duration in nanoseconds with the Prometheus string syntax.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Duration {
    pub nanos: i64,
}

impl Duration {
    pub fn new(nanos: i64) -> Self {
        Self { nanos }
    }

    /// The duration; negative values become zero.
    pub fn duration(&self) -> std::time::Duration {
        std::time::Duration::from_nanos(u64::try_from(self.nanos).unwrap_or(0))
    }

    pub fn to_yaml_string(&self) -> String {
        let s = esm_runtime::gofmt::format_duration(std::time::Duration::from_nanos(self.nanos.unsigned_abs()));
        if self.nanos < 0 { format!("-{s}") } else { s }
    }

    /// Parses the YAML scalar value.
    pub fn parse(s: &str) -> Result<Self> {
        let ms = metricsql::duration_value(s, 0)?;
        Ok(Self { nanos: ms.saturating_mul(1_000_000) })
    }
}

#[cfg(test)]
mod tests;
