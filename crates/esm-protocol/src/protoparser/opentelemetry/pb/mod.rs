//! `lib/protoparser/opentelemetry/pb`: decoding of OTLP `MetricsData` messages.
mod json;
mod points;

use std::borrow::Cow;
use std::collections::HashSet;

use anyhow::{Context, Result, anyhow};
use base64::Engine;

use crate::prompb::{Label, MetricType};
use crate::protobuf::{Field, next_field};

#[derive(Clone, Debug, Default)]
pub struct DecodeMetricsOptions {
    /// Don't add the scope metadata to the labels.
    pub disable_scope_metadata: bool,
    /// Don't promote all resource attributes to labels.
    pub disable_resource_attributes: bool,
    /// The attributes to promote if `disable_resource_attributes`, otherwise the ones to ignore.
    pub resource_attributes_list: HashSet<String>,
}

/// The description of the metric being decoded.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MetricMetadata<'a> {
    pub name: Cow<'a, [u8]>,
    pub unit: &'a [u8],
    pub description: &'a [u8],
    pub metric_type: MetricType,
}

/// Receives the decoded samples.
pub trait MetricPusher<'a> {
    fn push_sample(
        &mut self,
        mm: &MetricMetadata<'a>,
        suffix: &str,
        labels: &[Label<'a>],
        timestamp_nsecs: u64,
        value: f64,
        flags: u32,
    );

    fn push_metric_metadata(&mut self, mm: &MetricMetadata<'a>);
}

const NEXT_FIELD: &str = "cannot read the next field";

fn bytes<'a>(f: &Field<'a>, what: &str) -> Result<&'a [u8]> {
    f.bytes().ok_or_else(|| anyhow!("cannot read {what}"))
}

fn get<T>(v: Option<T>, what: &str) -> Result<T> {
    v.ok_or_else(|| anyhow!("cannot read {what}"))
}

/// The first length-delimited field `num` of the message.
fn find_bytes<'a>(mut src: &'a [u8], num: u32, what: &str) -> Result<Option<&'a [u8]>> {
    while !src.is_empty() {
        let f = next_field(&mut src).with_context(|| format!("cannot find {what}"))?;
        if f.num == num {
            return bytes(&f, what).map(Some);
        }
    }
    Ok(None)
}

/// Calls `visit` with every field of the message.
fn fields<'a>(mut src: &'a [u8], mut visit: impl FnMut(Field<'a>) -> Result<()>) -> Result<()> {
    while !src.is_empty() {
        visit(next_field(&mut src).context(NEXT_FIELD)?)?;
    }
    Ok(())
}

/// `strconv.FormatFloat(v, 'f', -1, 64)`.
fn format_float(v: f64) -> String {
    if v.is_infinite() {
        return if v > 0.0 { "+Inf" } else { "-Inf" }.to_owned();
    }
    v.to_string()
}

fn sub_field_name<'a>(prefix: &[u8], suffix: &'a [u8]) -> Cow<'a, [u8]> {
    if prefix.is_empty() {
        return Cow::Borrowed(suffix);
    }
    Cow::Owned([prefix, b".", suffix].concat())
}

/// A partly read message of a nested attribute value.
struct Frame<'a> {
    /// The unread fields.
    src: &'a [u8],
    /// A `KeyValueList` rather than an `AnyValue`.
    list: bool,
    /// The length of the label name of this message.
    name_len: usize,
}

/// The label name of the value being decoded: the attribute key and the keys nested in it.
struct Name<'a> {
    key: Cow<'a, [u8]>,
    /// `key` and the nested ones, once there are any.
    path: Vec<u8>,
}

impl<'a> Name<'a> {
    fn len(&self) -> usize {
        if self.path.is_empty() { self.key.len() } else { self.path.len() }
    }

    fn get(&self, len: usize) -> Cow<'a, [u8]> {
        if len == self.key.len() { self.key.clone() } else { Cow::Owned(self.path[..len].to_vec()) }
    }

    /// Replaces everything after the first `len` bytes with `.suffix`.
    fn push(&mut self, len: usize, suffix: &'a [u8]) -> usize {
        if len == 0 {
            (self.key, self.path) = (Cow::Borrowed(suffix), Vec::new());
            return suffix.len();
        }
        if self.path.is_empty() {
            self.path.extend_from_slice(&self.key);
        }
        self.path.truncate(len);
        self.path.push(b'.');
        self.path.extend_from_slice(suffix);
        self.path.len()
    }
}

/// How many levels of a nested value an error message names. A longer chain of contexts would
/// overflow the stack when dropped.
const MAX_ERROR_LEVELS: usize = 100;

/// Decodes one field of the message on top of the stack.
fn decode_step<'a>(stack: &mut Vec<Frame<'a>>, name: &mut Name<'a>, labels: &mut Vec<Label<'a>>) -> Result<()> {
    let Some(frame) = stack.last_mut() else { return Ok(()) };
    let f = next_field(&mut frame.src).context(NEXT_FIELD)?;
    let (list, name_len) = (frame.list, frame.name_len);
    if list {
        if f.num != 1 {
            return Ok(());
        }
        let data = bytes(&f, "Value data")?;
        let mut child = || -> Result<Option<Frame<'a>>> {
            let Some(key) = find_bytes(data, 1, "Key in KeyValue")? else {
                return Ok(None);
            };
            let name_len = name.push(name_len, key);
            let value = find_bytes(data, 2, "Value in KeyValue")?;
            Ok(value.map(|src| Frame { src, list: false, name_len }))
        };
        stack.extend(child().context("cannot decode KeyValue")?);
        return Ok(());
    }
    let value: Cow<'a, [u8]> = match f.num {
        1 => bytes(&f, "StringValue")?.into(),
        2 => get(f.bool_(), "BoolValue")?.to_string().into_bytes().into(),
        3 => get(f.int64(), "IntValue")?.to_string().into_bytes().into(),
        4 => format_float(get(f.double(), "DoubleValue")?).into_bytes().into(),
        5 => {
            let data = bytes(&f, "ArrayValue")?;
            json::array_value(data, 0).context("cannot decode ArrayValue")?.into_bytes().into()
        }
        6 => {
            let src = bytes(&f, "KeyValueList")?;
            stack.push(Frame { src, list: true, name_len });
            return Ok(());
        }
        7 => {
            let data = bytes(&f, "BytesValue")?;
            base64::engine::general_purpose::STANDARD.encode(data).into_bytes().into()
        }
        _ => return Ok(()),
    };
    labels.push(Label { name: name.get(name_len), value });
    Ok(())
}

/// Appends a label for every value in an `AnyValue`. Nested lists are walked with an explicit
/// stack, as their depth is only limited by the request size.
fn decode_any_value<'a>(src: &'a [u8], labels: &mut Vec<Label<'a>>, key: Cow<'a, [u8]>) -> Result<()> {
    let mut name = Name { key, path: Vec::new() };
    let mut stack = vec![Frame { src, list: false, name_len: name.len() }];
    while let Some(frame) = stack.last() {
        if frame.src.is_empty() {
            stack.pop();
            continue;
        }
        if let Err(mut e) = decode_step(&mut stack, &mut name, labels) {
            // The contexts Go adds while returning from its recursion.
            for level in (1..stack.len().min(MAX_ERROR_LEVELS)).rev() {
                e = if stack[level].list {
                    e.context("cannot decode KeyValueList")
                } else {
                    e.context("cannot decode AnyValue").context("cannot decode KeyValue")
                };
            }
            return Err(e);
        }
    }
    Ok(())
}

fn decode_key_value<'a>(src: &'a [u8], labels: &mut Vec<Label<'a>>, prefix: &'a [u8]) -> Result<()> {
    let Some(key) = find_bytes(src, 1, "Key in KeyValue")? else {
        return Ok(());
    };
    let key = sub_field_name(prefix, key);
    let Some(value) = find_bytes(src, 2, "Value in KeyValue")? else {
        return Ok(());
    };
    decode_any_value(value, labels, key).context("cannot decode AnyValue")
}

struct Decoder<'a, 'p, P: MetricPusher<'a>> {
    labels: Vec<Label<'a>>,
    mm: MetricMetadata<'a>,
    pusher: &'p mut P,
}

/// Decodes a `MetricsData` message, passing its samples to `pusher`.
pub fn decode_metrics_data<'a, P: MetricPusher<'a>>(
    src: &'a [u8],
    pusher: &mut P,
    options: &DecodeMetricsOptions,
) -> Result<()> {
    let mut d = Decoder { labels: Vec::new(), mm: MetricMetadata::default(), pusher };
    fields(src, |f| match f.num {
        1 => d.resource_metrics(bytes(&f, "ResourceMetrics")?, options).context("cannot unmarshal ResourceMetrics"),
        _ => Ok(()),
    })
}

impl<'a, P: MetricPusher<'a>> Decoder<'a, '_, P> {
    fn resource_metrics(&mut self, src: &'a [u8], options: &DecodeMetricsOptions) -> Result<()> {
        self.labels.clear();
        if let Some(resource) = find_bytes(src, 1, "Resource")? {
            self.resource(resource, options).context("cannot decode Resource")?;
        }
        let snapshot = self.labels.len();
        fields(src, |f| {
            if f.num == 2 {
                let data = bytes(&f, "ScopeMetrics")?;
                self.scope_metrics(data, options.disable_scope_metadata).context("cannot decode ScopeMetrics")?;
                self.labels.truncate(snapshot);
            }
            Ok(())
        })
    }

    fn resource(&mut self, src: &'a [u8], options: &DecodeMetricsOptions) -> Result<()> {
        fields(src, |f| {
            if f.num != 1 {
                return Ok(());
            }
            let data = bytes(&f, "Attributes")?;
            let Some(key) = find_bytes(data, 1, "Key in Attributes")? else {
                return Ok(());
            };
            let listed = std::str::from_utf8(key).is_ok_and(|k| options.resource_attributes_list.contains(k));
            if listed != options.disable_resource_attributes {
                return Ok(());
            }
            let Some(value) = find_bytes(data, 2, "Value in Attributes")? else {
                return Ok(());
            };
            decode_any_value(value, &mut self.labels, Cow::Borrowed(key)).context("cannot decode AnyValue")
        })
    }

    fn scope_metrics(&mut self, src: &'a [u8], disable_scope_metadata: bool) -> Result<()> {
        if !disable_scope_metadata && let Some(scope) = find_bytes(src, 1, "InstrumentationScope")? {
            self.instrumentation_scope(scope).context("cannot decode InstrumentationScope")?;
        }
        let snapshot = self.labels.len();
        fields(src, |f| {
            if f.num == 2 {
                self.metric(bytes(&f, "Metric")?).context("cannot unmarshal Metric")?;
                self.labels.truncate(snapshot);
            }
            Ok(())
        })
    }

    fn instrumentation_scope(&mut self, src: &'a [u8]) -> Result<()> {
        for (num, name, what) in [(1, b"scope.name".as_slice(), "scope name"), (2, b"scope.version", "scope version")] {
            let value = find_bytes(src, num, what)?.unwrap_or(b"unknown");
            self.labels.push(Label { name: Cow::Borrowed(name), value: Cow::Borrowed(value) });
        }
        fields(src, |f| match f.num {
            3 => decode_key_value(bytes(&f, "Attributes")?, &mut self.labels, b"scope.attributes")
                .context("cannot decode Attributes"),
            _ => Ok(()),
        })
    }

    fn metric(&mut self, src: &'a [u8]) -> Result<()> {
        self.mm = MetricMetadata {
            name: find_bytes(src, 1, "metric name")?.context("missing metric name")?.into(),
            unit: find_bytes(src, 3, "metric unit")?.unwrap_or_default(),
            ..Default::default()
        };
        let mut metadata = Vec::new();
        fields(src, |f| {
            match f.num {
                2 => self.mm.description = bytes(&f, "metric description")?,
                5 => self.gauge(bytes(&f, "Gauge")?).context("cannot unmarshal Gauge")?,
                7 => self.sum(bytes(&f, "Sum")?).context("cannot unmarshal Sum")?,
                9 => self.histogram(bytes(&f, "Histogram")?).context("cannot unmarshal Histogram")?,
                10 => self
                    .exponential_histogram(bytes(&f, "ExponentialHistogram")?)
                    .context("cannot unmarshal ExponentialHistogram")?,
                11 => self.summary(bytes(&f, "Summary")?).context("cannot unmarshal Summary")?,
                12 => {
                    decode_key_value(bytes(&f, "Metadata")?, &mut metadata, b"").context("cannot unmarshal Metadata")?
                }
                _ => {}
            }
            Ok(())
        })?;
        let prometheus_type = metadata.iter().find(|l| *l.name == *b"prometheus.type").map(|l| &*l.value);
        match prometheus_type {
            Some(b"unknown") => self.mm.metric_type = MetricType::UNKNOWN,
            Some(b"info") => self.mm.metric_type = MetricType::INFO,
            Some(b"stateset") => self.mm.metric_type = MetricType::STATESET,
            _ => {}
        }
        self.pusher.push_metric_metadata(&self.mm);
        Ok(())
    }
}

#[cfg(test)]
mod tests;
