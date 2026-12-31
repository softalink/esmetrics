//! `lib/prompb`: the Prometheus remote write messages.
mod histogram;
mod marshal;
mod unmarshal;

use std::borrow::Cow;
use std::fmt;

pub use marshal::marshal_write_request;

use crate::arena::recycle_vec;
use crate::quote_bytes;

/// A timeseries label. Values are bytes: they need not be valid UTF-8.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Label<'a> {
    pub name: Cow<'a, [u8]>,
    pub value: Cow<'a, [u8]>,
}

impl<'a> Label<'a> {
    /// A label borrowing `name` and `value`.
    pub fn new(name: &'a (impl AsRef<[u8]> + ?Sized), value: &'a (impl AsRef<[u8]> + ?Sized)) -> Self {
        Self { name: Cow::Borrowed(name.as_ref()), value: Cow::Borrowed(value.as_ref()) }
    }

    /// A label owning its bytes.
    pub fn owned(name: impl Into<Vec<u8>>, value: impl Into<Vec<u8>>) -> Label<'static> {
        Label { name: Cow::Owned(name.into()), value: Cow::Owned(value.into()) }
    }
}

/// Formats the labels sorted by name, an empty name standing for `__name__`.
pub fn labels_to_string(labels: &[Label]) -> String {
    let mut sorted: Vec<&Label> = labels.iter().collect();
    sorted.sort_by(|a, b| a.name.cmp(&b.name));
    let items: Vec<String> = sorted
        .iter()
        .map(|l| {
            let name: &[u8] = if l.name.is_empty() { b"__name__" } else { &l.name };
            format!("{}={}", String::from_utf8_lossy(name), quote_bytes(&l.value))
        })
        .collect();
    format!("{{{}}}", items.join(","))
}

/// A timeseries sample.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Sample {
    pub value: f64,
    pub timestamp: i64,
}

/// The type of a metric family.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MetricType(pub u32);

impl MetricType {
    pub const UNKNOWN: Self = Self(0);
    pub const COUNTER: Self = Self(1);
    pub const GAUGE: Self = Self(2);
    pub const HISTOGRAM: Self = Self(3);
    pub const GAUGE_HISTOGRAM: Self = Self(4);
    pub const SUMMARY: Self = Self(5);
    pub const INFO: Self = Self(6);
    pub const STATESET: Self = Self(7);
}

impl fmt::Display for MetricType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        const NAMES: [&str; 8] =
            ["unknown", "counter", "gauge", "histogram", "gauge histogram", "summary", "info", "stateset"];
        match NAMES.get(self.0 as usize) {
            Some(name) => f.write_str(name),
            None => write!(f, "unknown({})", self.0),
        }
    }
}

/// Metadata of a metric family.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MetricMetadata<'a> {
    pub metric_type: MetricType,
    pub metric_family_name: Cow<'a, [u8]>,
    pub help: Cow<'a, [u8]>,
    pub unit: Cow<'a, [u8]>,
    pub account_id: u32,
    pub project_id: u32,
}

/// One series of a [`WriteRequest`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TimeSeries<'r, 'a> {
    pub labels: &'r [Label<'a>],
    pub samples: &'r [Sample],
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct SeriesRec {
    labels: (u32, u32),
    samples: (u32, u32),
}

/// A remote write request. The labels and samples of all series live in two shared arrays.
#[derive(Debug, Default, PartialEq)]
pub struct WriteRequest<'a> {
    series: Vec<SeriesRec>,
    labels: Vec<Label<'a>>,
    samples: Vec<Sample>,
    pub metadata: Vec<MetricMetadata<'a>>,
}

impl<'a> WriteRequest<'a> {
    pub fn reset(&mut self) {
        self.series.clear();
        self.labels.clear();
        self.samples.clear();
        self.metadata.clear();
    }

    /// Empties the request, so it can hold data of another buffer.
    pub fn recycle<'b>(self) -> WriteRequest<'b> {
        WriteRequest {
            series: recycle_vec(self.series),
            labels: recycle_vec(self.labels),
            samples: recycle_vec(self.samples),
            metadata: recycle_vec(self.metadata),
        }
    }

    pub fn push_series(&mut self, labels: &[Label<'a>], samples: &[Sample]) {
        let (l, s) = (self.labels.len() as u32, self.samples.len() as u32);
        self.labels.extend_from_slice(labels);
        self.samples.extend_from_slice(samples);
        self.series.push(SeriesRec { labels: (l, self.labels.len() as u32), samples: (s, self.samples.len() as u32) });
    }

    pub fn timeseries(&self) -> impl ExactSizeIterator<Item = TimeSeries<'_, 'a>> {
        self.series.iter().map(|s| TimeSeries {
            labels: &self.labels[s.labels.0 as usize..s.labels.1 as usize],
            samples: &self.samples[s.samples.0 as usize..s.samples.1 as usize],
        })
    }

    pub fn is_empty(&self) -> bool {
        self.series.is_empty() && self.metadata.is_empty()
    }
}

#[cfg(test)]
mod tests;
