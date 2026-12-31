//! Conversion of samples to time series of VictoriaMetrics.
use std::collections::HashMap;

use anyhow::Result;
use esm_runtime::gofmt::format_e3;

use super::proto::{Label, Sample};
use crate::tsdb::histogram::FloatHistogram;
use crate::vm::{LabelPair, TimeSeries};

/// A single native histogram sample.
#[derive(Clone, Debug)]
pub struct HistogramSample {
    pub timestamp: i64,
    pub histogram: FloatHistogram,
}

/// Splits the name of the metric off the labels.
fn convert_labels(labels: &[Label]) -> (String, Vec<LabelPair>) {
    let mut name = String::new();
    let mut label_pairs = Vec::with_capacity(labels.len());
    for label in labels {
        if label.name == "__name__" {
            name.clone_from(&label.value);
        } else {
            label_pairs.push(LabelPair { name: label.name.clone(), value: label.value.clone() });
        }
    }
    (name, label_pairs)
}

pub fn convert_samples(samples: Vec<Sample>, labels: &[Label]) -> TimeSeries {
    let (name, label_pairs) = convert_labels(labels);
    let (timestamps, values) = samples.into_iter().map(|s| (s.timestamp, s.value)).unzip();
    TimeSeries { name, label_pairs, timestamps, values }
}

/// Converts native histogram samples into VictoriaMetrics histogram time series in the same way as VictoriaMetrics
/// converts native histograms received via Prometheus remote write protocol: every native histogram sample is converted
/// into `<name>_count` and `<name>_sum` series plus a set of `<name>_bucket` series with `vmrange` labels containing
/// non-cumulative bucket counts. The only difference is that for native histograms with custom buckets the bounds are
/// taken from the custom values.
/// See <https://prometheus.io/docs/specs/native_histograms/#data-model>
pub fn convert_histograms(samples: &[HistogramSample], labels: &[Label]) -> Result<Vec<TimeSeries>> {
    let (name, label_pairs) = convert_labels(labels);
    // VictoriaMetrics skips native histograms without the metric name, too.
    if samples.is_empty() || name.is_empty() {
        return Ok(Vec::new());
    }
    let timestamps: Vec<i64> = samples.iter().map(|s| s.timestamp).collect();
    let new_series = |suffix: &str, values: Vec<f64>| TimeSeries {
        name: format!("{name}{suffix}"),
        label_pairs: label_pairs.clone(),
        timestamps: timestamps.clone(),
        values,
    };
    let mut result = vec![
        new_series("_count", samples.iter().map(|s| s.histogram.count).collect()),
        new_series("_sum", samples.iter().map(|s| s.histogram.sum).collect()),
    ];
    // The positions of the buckets in the result by their ranges.
    let mut positions: HashMap<String, usize> = HashMap::new();
    for sample in samples {
        for b in sample.histogram.buckets()? {
            if b.count.is_nan() || b.count <= 0.0 {
                continue;
            }
            let vmrange = format!("{}...{}", format_e3(b.lower), format_e3(b.upper));
            let position = *positions.entry(vmrange).or_insert_with_key(|vmrange| {
                let vmrange = LabelPair { name: "vmrange".to_owned(), value: vmrange.clone() };
                result.push(TimeSeries {
                    name: format!("{name}_bucket"),
                    label_pairs: label_pairs.iter().cloned().chain([vmrange]).collect(),
                    ..TimeSeries::default()
                });
                result.len() - 1
            });
            result[position].timestamps.push(sample.timestamp);
            result[position].values.push(b.count);
        }
    }
    Ok(result)
}
