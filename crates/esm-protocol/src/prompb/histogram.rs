//! Conversion of native histograms into `_count`, `_sum` and `vmrange` bucket series.
use std::borrow::Cow;

use anyhow::{Context, Result};
use esm_runtime::gofmt;

use super::unmarshal::get;
use super::{Label, Sample, SeriesRec, WriteRequest};
use crate::protobuf::next_field;

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct BucketSpan {
    pub offset: i32,
    pub length: u32,
}

#[derive(Debug, Default)]
pub(super) struct NativeHistogram {
    pub is_count_float: bool,
    pub count_int: u64,
    pub count_float: f64,
    pub sum: f64,
    pub schema: i32,
    pub zero_threshold: f64,
    pub is_zero_count_float: bool,
    pub zero_count_int: u64,
    pub zero_count_float: f64,
    pub timestamp: i64,
    pub negative_spans: Vec<BucketSpan>,
    pub negative_deltas: Vec<i64>,
    pub negative_counts: Vec<f64>,
    pub positive_spans: Vec<BucketSpan>,
    pub positive_deltas: Vec<i64>,
    pub positive_counts: Vec<f64>,
}

fn bucket_span(mut src: &[u8]) -> Result<BucketSpan> {
    let mut span = BucketSpan::default();
    while !src.is_empty() {
        let f = next_field(&mut src).context("cannot read next field")?;
        match f.num {
            1 => span.offset = get(f.sint32(), "offset")?,
            2 => span.length = get(f.uint32(), "length")?,
            _ => {}
        }
    }
    Ok(span)
}

fn decode(mut src: &[u8]) -> Result<NativeHistogram> {
    let mut h = NativeHistogram::default();
    while !src.is_empty() {
        let f = next_field(&mut src).context("cannot read next field")?;
        match f.num {
            1 => h.count_int = get(f.uint64(), "count_int")?,
            2 => {
                h.count_float = get(f.double(), "count_float")?;
                h.is_count_float = true;
            }
            3 => h.sum = get(f.double(), "sum")?,
            4 => h.schema = get(f.sint32(), "schema")?,
            5 => h.zero_threshold = get(f.double(), "zero_threshold")?,
            6 => h.zero_count_int = get(f.uint64(), "zero_count_int")?,
            7 => {
                h.zero_count_float = get(f.double(), "zero_count_float")?;
                h.is_zero_count_float = true;
            }
            8 => {
                let span = bucket_span(get(f.bytes(), "negative_spans")?).context("cannot decode negative_spans")?;
                h.negative_spans.push(span);
            }
            9 => get(f.unpack_sint64s(&mut h.negative_deltas), "negative_deltas")?,
            10 => get(f.unpack_doubles(&mut h.negative_counts), "negative_counts")?,
            11 => {
                let span = bucket_span(get(f.bytes(), "positive_spans")?).context("cannot decode positive_spans")?;
                h.positive_spans.push(span);
            }
            12 => get(f.unpack_sint64s(&mut h.positive_deltas), "positive_deltas")?,
            13 => get(f.unpack_doubles(&mut h.positive_counts), "positive_counts")?,
            15 => h.timestamp = get(f.int64(), "timestamp")?,
            _ => {}
        }
    }
    Ok(h)
}

/// `%.3e...%.3e`, the value of a `vmrange` label.
pub(super) fn format_vmrange(start: f64, end: f64) -> String {
    format!("{}...{}", gofmt::format_e3(start), gofmt::format_e3(end))
}

/// Appends the series of the histogram in `src` for the labels at `base`.
pub(super) fn unmarshal_histogram(wr: &mut WriteRequest, src: &[u8], base: (u32, u32)) -> Result<()> {
    let h = decode(src)?;
    let base = base.0 as usize..base.1 as usize;
    let Some(name_idx) = base.clone().find(|&i| *wr.labels[i].name == *b"__name__") else {
        return Ok(());
    };
    let base_name = wr.labels[name_idx].value.clone();
    if base_name.is_empty() {
        return Ok(());
    }
    let mut series = SeriesBuilder { wr, base, name_idx, name: Vec::new(), timestamp: h.timestamp };

    let count = if h.is_count_float { h.count_float } else { h.count_int as f64 };
    series.set_name(&base_name, "_count");
    series.push(None, count);
    series.set_name(&base_name, "_sum");
    series.push(None, h.sum);

    series.set_name(&base_name, "_bucket");
    let zero_count = if h.is_zero_count_float { h.zero_count_float } else { h.zero_count_int as f64 };
    if zero_count > 0.0 {
        series.push(Some(format_vmrange(-h.zero_threshold, h.zero_threshold)), zero_count);
    }
    let base_factor = 2f64.powf(2f64.powf(-f64::from(h.schema)));
    series.spans(&h.positive_spans, &h.positive_deltas, &h.positive_counts, base_factor, false);
    series.spans(&h.negative_spans, &h.negative_deltas, &h.negative_counts, base_factor, true);
    Ok(())
}

struct SeriesBuilder<'w, 'a> {
    wr: &'w mut WriteRequest<'a>,
    base: std::ops::Range<usize>,
    name_idx: usize,
    name: Vec<u8>,
    timestamp: i64,
}

impl SeriesBuilder<'_, '_> {
    fn set_name(&mut self, base_name: &[u8], suffix: &str) {
        self.name = [base_name, suffix.as_bytes()].concat();
    }

    fn push(&mut self, vmrange: Option<String>, value: f64) {
        let wr = &mut *self.wr;
        let labels_start = wr.labels.len();
        for i in self.base.clone() {
            let mut label = wr.labels[i].clone();
            if i == self.name_idx {
                label.value = Cow::Owned(self.name.clone());
            }
            wr.labels.push(label);
        }
        if let Some(vmrange) = vmrange {
            wr.labels.push(Label { name: Cow::Borrowed(b"vmrange"), value: Cow::Owned(vmrange.into_bytes()) });
        }
        let samples_start = wr.samples.len();
        wr.samples.push(Sample { value, timestamp: self.timestamp });
        wr.series.push(SeriesRec {
            labels: (labels_start as u32, wr.labels.len() as u32),
            samples: (samples_start as u32, wr.samples.len() as u32),
        });
    }

    fn spans(&mut self, spans: &[BucketSpan], deltas: &[i64], float_counts: &[f64], base: f64, negative: bool) {
        let mut bucket_idx = 0i32;
        let (mut delta_idx, mut float_idx) = (0, 0);
        let mut cum_delta = 0i64;
        for span in spans {
            bucket_idx = bucket_idx.wrapping_add(span.offset);
            for _ in 0..span.length {
                let count = if float_counts.is_empty() {
                    let Some(&d) = deltas.get(delta_idx) else { return };
                    cum_delta = cum_delta.wrapping_add(d);
                    delta_idx += 1;
                    cum_delta as f64
                } else {
                    let Some(&c) = float_counts.get(float_idx) else { return };
                    float_idx += 1;
                    c
                };
                if count > 0.0 {
                    let mut upper = base.powf(f64::from(bucket_idx));
                    let mut lower = upper / base;
                    if negative {
                        (lower, upper) = (-upper, -lower);
                    }
                    self.push(Some(format_vmrange(lower, upper)), count);
                }
                bucket_idx = bucket_idx.wrapping_add(1);
            }
        }
    }
}
