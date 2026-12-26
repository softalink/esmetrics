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

// Cloning the key keeps borrowed names borrowed.
#[allow(clippy::ptr_arg)]
fn decode_any_value<'a>(src: &'a [u8], labels: &mut Vec<Label<'a>>, key: &Cow<'a, [u8]>) -> Result<()> {
    fields(src, |f| {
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
                let data = bytes(&f, "KeyValueList")?;
                return decode_key_value_list(data, labels, key).context("cannot decode KeyValueList");
            }
            7 => {
                let data = bytes(&f, "BytesValue")?;
                base64::engine::general_purpose::STANDARD.encode(data).into_bytes().into()
            }
            _ => return Ok(()),
        };
        labels.push(Label { name: key.clone(), value });
        Ok(())
    })
}

fn decode_key_value<'a>(src: &'a [u8], labels: &mut Vec<Label<'a>>, prefix: &[u8]) -> Result<()> {
    let Some(key) = find_bytes(src, 1, "Key in KeyValue")? else {
        return Ok(());
    };
    let key = sub_field_name(prefix, key);
    let Some(value) = find_bytes(src, 2, "Value in KeyValue")? else {
        return Ok(());
    };
    decode_any_value(value, labels, &key).context("cannot decode AnyValue")
}

fn decode_key_value_list<'a>(src: &'a [u8], labels: &mut Vec<Label<'a>>, prefix: &[u8]) -> Result<()> {
    fields(src, |f| match f.num {
        1 => decode_key_value(bytes(&f, "Value data")?, labels, prefix).context("cannot decode KeyValue"),
        _ => Ok(()),
    })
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
            decode_any_value(value, &mut self.labels, &Cow::Borrowed(key)).context("cannot decode AnyValue")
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
            name: find_bytes(src, 1, "metric name")?.unwrap_or_default().into(),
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
