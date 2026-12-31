//! `model/histogram` of Prometheus: native histograms and the bounds of their buckets.

// Copyright The Prometheus Authors
// Licensed under the Apache License, Version 2.0, see LICENSE.
// Translated from Go to Rust and modified.

mod bounds;

use anyhow::{Result, bail};

const EXPONENTIAL_SCHEMA_MAX: i32 = 8;
const EXPONENTIAL_SCHEMA_MAX_RESERVED: i32 = 52;
const EXPONENTIAL_SCHEMA_MIN_RESERVED: i32 = -9;
pub const CUSTOM_BUCKETS_SCHEMA: i32 = -53;

/// Fails if the bounds of the buckets are unknown.
pub fn check_schema(schema: i32) -> Result<()> {
    let is_exponential = (EXPONENTIAL_SCHEMA_MIN_RESERVED..=EXPONENTIAL_SCHEMA_MAX_RESERVED).contains(&schema);
    if is_exponential || schema == CUSTOM_BUCKETS_SCHEMA {
        return Ok(());
    }
    bail!(
        "histogram has an unknown schema, which must be between {EXPONENTIAL_SCHEMA_MIN_RESERVED} and \
         {EXPONENTIAL_SCHEMA_MAX_RESERVED} for exponential buckets, or {CUSTOM_BUCKETS_SCHEMA} for custom buckets, \
         got schema {schema}"
    )
}

/// `math.Ldexp` for finite `frac` which aren't subnormal.
pub fn ldexp(frac: f64, exp: i64) -> f64 {
    let pow2 = |exp: i64| 2f64.powi(exp as i32);
    // Everything beyond is zero or infinity anyway.
    let exp = exp.clamp(-1200, 1200);
    if exp < -1000 {
        // Only the last multiplication may round.
        return frac * pow2(-1000) * pow2(exp + 1000);
    }
    let half = exp / 2;
    frac * pow2(half) * pow2(exp - half)
}

/// Consecutive buckets.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Span {
    /// The gap to the previous span, or the index of the first bucket for the first one.
    pub offset: i32,
    pub length: u32,
}

/// A bucket with its absolute count.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bucket {
    pub lower: f64,
    pub upper: f64,
    pub count: f64,
}

/// A native histogram with absolute counts.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FloatHistogram {
    pub schema: i32,
    pub zero_threshold: f64,
    pub zero_count: f64,
    pub count: f64,
    pub sum: f64,
    pub positive_spans: Vec<Span>,
    pub negative_spans: Vec<Span>,
    pub positive_buckets: Vec<f64>,
    pub negative_buckets: Vec<f64>,
    pub custom_values: Vec<f64>,
}

/// Yields the indexes of the buckets in ascending order.
fn bucket_indexes(spans: &[Span]) -> impl Iterator<Item = i32> + '_ {
    let mut start = 0i32;
    spans.iter().flat_map(move |s| {
        let first = start.wrapping_add(s.offset);
        start = first.wrapping_add(s.length as i32);
        (0..s.length).map(move |i| first.wrapping_add(i as i32))
    })
}

/// Yields the indexes of the buckets in descending order.
fn reverse_bucket_indexes(spans: &[Span]) -> impl Iterator<Item = i32> + '_ {
    let mut end = spans.iter().fold(0i32, |acc, s| acc.wrapping_add(s.offset).wrapping_add(s.length as i32));
    spans.iter().rev().flat_map(move |s| {
        let last = end.wrapping_sub(1);
        end = end.wrapping_sub(s.length as i32).wrapping_sub(s.offset);
        (0..s.length).map(move |i| last.wrapping_sub(i as i32))
    })
}

/// Merges the buckets, so that they fit `target_schema`.
fn reduce_resolution(
    spans: &[Span],
    buckets: &[f64],
    schema: i32,
    target_schema: i32,
) -> Result<(Vec<Span>, Vec<f64>)> {
    if let Some(n) = spans.iter().skip(1).position(|s| s.offset < 0) {
        let offset = spans[n + 1].offset;
        bail!("span number {} with offset {offset}: histogram has a span whose offset is negative", n + 2);
    }
    let length: u64 = spans.iter().map(|s| u64::from(s.length)).sum();
    if length != buckets.len() as u64 {
        let have = buckets.len();
        bail!(
            "spans need {length} buckets, have {have} buckets: histogram spans specify different number of buckets \
             than provided"
        );
    }
    let (mut target_spans, mut target_buckets): (Vec<Span>, Vec<f64>) = Default::default();
    let mut last = 0i32;
    // Bigger shifts have the same result.
    let shift = (schema - target_schema).min(31);
    for (index, &count) in bucket_indexes(spans).zip(buckets) {
        let target = (index.wrapping_sub(1) >> shift) + 1;
        match (target_spans.last_mut(), target_buckets.last_mut()) {
            (Some(_), Some(bucket)) if target == last => *bucket += count,
            (Some(span), _) if target == last + 1 => {
                span.length += 1;
                target_buckets.push(count);
            }
            (span, _) => {
                let offset = if span.is_some() { target - last - 1 } else { target };
                target_spans.push(Span { offset, length: 1 });
                target_buckets.push(count);
            }
        }
        last = target;
    }
    Ok((target_spans, target_buckets))
}

impl FloatHistogram {
    /// Converts a schema with a higher resolution than the supported ones. Newer versions of Prometheus may use it.
    pub fn with_supported_schema(self) -> Result<FloatHistogram> {
        check_schema(self.schema)?;
        if self.schema <= EXPONENTIAL_SCHEMA_MAX {
            return Ok(self);
        }
        let reduce = |spans, buckets| reduce_resolution(spans, buckets, self.schema, EXPONENTIAL_SCHEMA_MAX);
        let (positive_spans, positive_buckets) = reduce(&self.positive_spans, &self.positive_buckets)?;
        let (negative_spans, negative_buckets) = reduce(&self.negative_spans, &self.negative_buckets)?;
        Ok(FloatHistogram {
            schema: EXPONENTIAL_SCHEMA_MAX,
            positive_spans,
            positive_buckets,
            negative_spans,
            negative_buckets,
            ..self
        })
    }

    /// The upper bound of the positive bucket with the given index.
    fn bound(&self, index: i32) -> Result<f64> {
        if self.schema != CUSTOM_BUCKETS_SCHEMA {
            return Ok(bounds::exponential(index, self.schema));
        }
        let len = self.custom_values.len();
        match usize::try_from(index) {
            Err(_) if index == -1 => Ok(f64::NEG_INFINITY),
            Ok(i) if i == len => Ok(f64::INFINITY),
            Ok(i) if i < len => Ok(self.custom_values[i]),
            _ => bail!("index {index} out of bounds for custom bounds of length {len}"),
        }
    }

    /// All the buckets in ascending order. A bucket which overlaps with the zero bucket ends at the zero threshold.
    ///
    /// The schema must be a supported one.
    pub fn buckets(&self) -> Result<Vec<Bucket>> {
        let zero = self.zero_threshold;
        let mut buckets = Vec::new();
        if self.schema == CUSTOM_BUCKETS_SCHEMA && !self.negative_buckets.is_empty() {
            bail!("custom buckets: must not have negative buckets");
        }
        let negative = reverse_bucket_indexes(&self.negative_spans).zip(self.negative_buckets.iter().rev());
        for (index, &count) in negative {
            let mut b = Bucket { lower: -self.bound(index)?, upper: -self.bound(index.wrapping_sub(1))?, count };
            if b.upper < 0.0 && b.upper > -zero {
                b.upper = -zero;
            }
            buckets.push(b);
        }
        // Histograms with custom buckets have no zero bucket. Go panics if they claim to have one.
        if self.zero_count > 0.0 && self.schema != CUSTOM_BUCKETS_SCHEMA {
            buckets.push(Bucket { lower: -zero, upper: zero, count: self.zero_count });
        }
        for (index, &count) in bucket_indexes(&self.positive_spans).zip(&self.positive_buckets) {
            let mut b = Bucket { lower: self.bound(index.wrapping_sub(1))?, upper: self.bound(index)?, count };
            if b.lower > 0.0 && b.lower < zero {
                b.lower = zero;
            } else if b.upper < 0.0 && b.upper > -zero {
                b.upper = -zero;
            }
            buckets.push(b);
        }
        Ok(buckets)
    }
}

#[cfg(test)]
mod tests;
