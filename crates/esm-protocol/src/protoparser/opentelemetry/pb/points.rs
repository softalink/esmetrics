//! Data points of the five metric kinds.
use std::borrow::Cow;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use anyhow::{Context, Result};
use esm_runtime::logger::{LogThrottler, with_throttler};
use esm_runtime::{gofmt, throttled_warnf};

use super::{Decoder, MetricPusher, bytes, decode_key_value, fields, format_float, get};
use crate::prompb::{Label, MetricType, labels_to_string};

static SKIPPED_SAMPLES: LazyLock<Arc<LogThrottler>> =
    LazyLock::new(|| with_throttler("otlp_skipped_sample", Duration::from_secs(5)));

#[derive(Default)]
struct Buckets {
    offset: i32,
    counts: Vec<u64>,
}

#[derive(Default)]
struct ExponentialPoint {
    timestamp: u64,
    count: u64,
    sum: Option<f64>,
    scale: i32,
    zero_count: u64,
    positive: Buckets,
    negative: Buckets,
    flags: u32,
    zero_threshold: f64,
}

fn vmrange(start: f64, end: f64) -> String {
    format!("{}...{}", gofmt::format_e3(start), gofmt::format_e3(end))
}

impl<'a, P: MetricPusher<'a>> Decoder<'a, '_, P> {
    fn push(&mut self, suffix: &str, timestamp: u64, value: f64, flags: u32) {
        self.pusher.push_sample(&self.mm, suffix, &self.labels, timestamp, value, flags);
    }

    /// Pushes a sample with the extra label `name`.
    fn push_with(&mut self, name: &'static str, value: String, suffix: &str, sample: (u64, f64, u32)) {
        let label = Label { name: Cow::Borrowed(name.as_bytes()), value: Cow::Owned(value.into_bytes()) };
        self.labels.push(label);
        self.push(suffix, sample.0, sample.1, sample.2);
        self.labels.pop();
    }

    /// Decodes every `DataPoints` field, restoring the labels after each.
    fn data_points(&mut self, src: &'a [u8], mut point: impl FnMut(&mut Self, &'a [u8]) -> Result<()>) -> Result<()> {
        let snapshot = self.labels.len();
        fields(src, |f| {
            if f.num == 1 {
                point(self, bytes(&f, "DataPoints")?).context("cannot unmarshal DataPoints")?;
                self.labels.truncate(snapshot);
            }
            Ok(())
        })
    }

    pub(super) fn gauge(&mut self, src: &'a [u8]) -> Result<()> {
        self.mm.metric_type = MetricType::GAUGE;
        self.data_points(src, Self::number_point)
    }

    pub(super) fn sum(&mut self, src: &'a [u8]) -> Result<()> {
        let mut monotonic = false;
        fields(src, |f| {
            if f.num == 3 {
                monotonic = get(f.bool_(), "IsMonotonic")?;
            }
            Ok(())
        })?;
        self.mm.metric_type = if monotonic { MetricType::COUNTER } else { MetricType::GAUGE };
        self.data_points(src, Self::number_point)
    }

    fn number_point(&mut self, src: &'a [u8]) -> Result<()> {
        let (mut timestamp, mut value, mut flags) = (0, 0.0, 0);
        fields(src, |f| {
            match f.num {
                7 => decode_key_value(bytes(&f, "Attributes")?, &mut self.labels, b"")
                    .context("cannot unmarshal Attributes")?,
                3 => timestamp = get(f.fixed64(), "TimeUnixNano")?,
                4 => value = get(f.double(), "DoubleValue")?,
                6 => value = get(f.sfixed64(), "IntValue")? as f64,
                8 => flags = get(f.uint32(), "Flags")?,
                _ => {}
            }
            Ok(())
        })?;
        self.push("", timestamp, value, flags);
        Ok(())
    }

    pub(super) fn histogram(&mut self, src: &'a [u8]) -> Result<()> {
        self.mm.metric_type = MetricType::HISTOGRAM;
        self.data_points(src, Self::histogram_point)
    }

    fn histogram_point(&mut self, src: &'a [u8]) -> Result<()> {
        let (mut timestamp, mut count, mut sum, mut flags) = (0, 0, None, 0);
        let (mut counts, mut bounds) = (Vec::new(), Vec::new());
        fields(src, |f| {
            match f.num {
                9 => decode_key_value(bytes(&f, "Attributes")?, &mut self.labels, b"")
                    .context("cannot unmarshal Attributes")?,
                3 => timestamp = get(f.fixed64(), "TimeUnixNano")?,
                4 => count = get(f.fixed64(), "Count")?,
                5 => sum = Some(get(f.double(), "Sum")?),
                6 => get(f.unpack_fixed64s(&mut counts), "BucketCounts")?,
                7 => get(f.unpack_doubles(&mut bounds), "ExplicitBounds")?,
                10 => flags = get(f.uint32(), "Flags")?,
                _ => {}
            }
            Ok(())
        })?;
        let Some((&last, finite)) = counts.split_last() else {
            return Ok(());
        };
        if finite.len() != bounds.len() {
            throttled_warnf!(
                SKIPPED_SAMPLES,
                "opentelemetry: unexpected number of buckets for {}; got {}; want {}",
                labels_to_string(&self.labels),
                counts.len(),
                bounds.len() + 1
            );
            return Ok(());
        }
        self.push("_count", timestamp, count as f64, flags);
        if let Some(sum) = sum {
            self.push("_sum", timestamp, sum, flags);
        }
        let mut cumulative = 0u64;
        for (&bound, &n) in bounds.iter().zip(finite) {
            cumulative = cumulative.wrapping_add(n);
            self.push_with("le", format_float(bound), "_bucket", (timestamp, cumulative as f64, flags));
        }
        cumulative = cumulative.wrapping_add(last);
        self.push_with("le", "+Inf".to_owned(), "_bucket", (timestamp, cumulative as f64, flags));
        Ok(())
    }

    pub(super) fn exponential_histogram(&mut self, src: &'a [u8]) -> Result<()> {
        self.mm.metric_type = MetricType::HISTOGRAM;
        self.data_points(src, Self::exponential_point)
    }

    fn exponential_point(&mut self, src: &'a [u8]) -> Result<()> {
        let mut p = ExponentialPoint::default();
        fields(src, |f| {
            match f.num {
                1 => decode_key_value(bytes(&f, "Attributes")?, &mut self.labels, b"")
                    .context("cannot unmarshal Attributes")?,
                3 => p.timestamp = get(f.fixed64(), "TimeUnixNano")?,
                4 => p.count = get(f.fixed64(), "Count")?,
                5 => p.sum = Some(get(f.double(), "Sum")?),
                6 => p.scale = get(f.sint32(), "Scale")?,
                7 => p.zero_count = get(f.fixed64(), "ZeroCount")?,
                8 => decode_buckets(&mut p.positive, bytes(&f, "Positive")?).context("cannot unmarshal Positive")?,
                9 => decode_buckets(&mut p.negative, bytes(&f, "Negative")?).context("cannot unmarshal Negative")?,
                10 => p.flags = get(f.uint32(), "Flags")?,
                14 => p.zero_threshold = get(f.double(), "ZeroThreshold")?,
                _ => {}
            }
            Ok(())
        })?;
        self.push("_count", p.timestamp, p.count as f64, p.flags);
        if let Some(sum) = p.sum {
            self.push("_sum", p.timestamp, sum, p.flags);
        }
        if p.zero_count > 0 {
            let range = vmrange(-p.zero_threshold, p.zero_threshold);
            self.push_with("vmrange", range, "_bucket", (p.timestamp, p.zero_count as f64, p.flags));
        }
        let ratio = 2f64.powf(-f64::from(p.scale));
        let base = 2f64.powf(ratio);
        for (buckets, negative) in [(&p.positive, false), (&p.negative, true)] {
            let first = 2f64.powf(f64::from(buckets.offset) * ratio);
            for (i, &n) in buckets.counts.iter().enumerate().filter(|&(_, &n)| n > 0) {
                let lower = first * base.powf(i as f64);
                let upper = lower * base;
                let range = if negative { vmrange(-upper, -lower) } else { vmrange(lower, upper) };
                self.push_with("vmrange", range, "_bucket", (p.timestamp, n as f64, p.flags));
            }
        }
        Ok(())
    }

    pub(super) fn summary(&mut self, src: &'a [u8]) -> Result<()> {
        self.mm.metric_type = MetricType::SUMMARY;
        self.data_points(src, Self::summary_point)
    }

    fn summary_point(&mut self, src: &'a [u8]) -> Result<()> {
        let (mut timestamp, mut count, mut sum, mut flags) = (0, 0, 0.0, 0);
        let mut quantiles = Vec::new();
        fields(src, |f| {
            match f.num {
                7 => decode_key_value(bytes(&f, "Attributes")?, &mut self.labels, b"")
                    .context("cannot unmarshal Attributes")?,
                3 => timestamp = get(f.fixed64(), "TimeUnixNano")?,
                4 => count = get(f.fixed64(), "Count")?,
                5 => sum = get(f.double(), "Sum")?,
                6 => {
                    let (mut quantile, mut value) = (0.0, 0.0);
                    fields(bytes(&f, "QuantileValues")?, |q| {
                        match q.num {
                            1 => quantile = get(q.double(), "Quantile")?,
                            2 => value = get(q.double(), "Value")?,
                            _ => {}
                        }
                        Ok(())
                    })
                    .context("cannot unmarshal QuantileValues")?;
                    quantiles.push((quantile, value));
                }
                8 => flags = get(f.uint32(), "Flags")?,
                _ => {}
            }
            Ok(())
        })?;
        self.push("_count", timestamp, count as f64, flags);
        self.push("_sum", timestamp, sum, flags);
        for (quantile, value) in quantiles {
            self.push_with("quantile", format_float(quantile), "", (timestamp, value, flags));
        }
        Ok(())
    }
}

fn decode_buckets(b: &mut Buckets, src: &[u8]) -> Result<()> {
    fields(src, |f| {
        match f.num {
            1 => b.offset = get(f.sint32(), "Offset")?,
            2 => get(f.unpack_uint64s(&mut b.counts), "BucketCounts")?,
            _ => {}
        }
        Ok(())
    })
}
