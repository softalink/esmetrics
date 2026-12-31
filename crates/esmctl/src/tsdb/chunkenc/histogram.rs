//! The encodings of native histograms with integer and float counts. They differ only in how the counts are stored.

// Copyright The Prometheus Authors
// Licensed under the Apache License, Version 2.0, see LICENSE.
// Translated from Go to Rust and modified.

use anyhow::{Result, bail};
use esm_encoding::decimal::is_stale_nan;

use super::bitreader::eof;
use super::start_time::StartTimes;
use super::xor::XorValue;
use super::{BitReader, split_header, varbit};
use crate::tsdb::histogram::{CUSTOM_BUCKETS_SCHEMA, FloatHistogram, Span, check_schema, ldexp};

/// The two bytes with the number of samples and the flags.
const HEADER_SIZE: usize = 3;
/// The flags are in the highest bits of the number of samples in chunks with start timestamps.
const START_TIME_COUNT_MASK: u16 = 0x3fff;

/// How counts are stored.
pub trait Kind {
    /// A count with what is needed to decode the next one.
    type Count: Clone;
    fn read_first_count(r: &mut BitReader<'_>) -> Result<Self::Count>;
    fn read_first_bucket(r: &mut BitReader<'_>) -> Result<Self::Count>;
    fn read_next(count: &mut Self::Count, r: &mut BitReader<'_>) -> Result<()>;
    fn to_float(count: &Self::Count) -> f64;
    /// The absolute counts of buckets.
    fn buckets_to_floats(buckets: &[Self::Count]) -> Vec<f64>;
}

/// Integers, stored as deltas of deltas.
pub struct CountKind;

#[derive(Clone)]
pub struct IntCount {
    value: i64,
    delta: i64,
}

impl Kind for CountKind {
    type Count = IntCount;

    fn read_first_count(r: &mut BitReader<'_>) -> Result<IntCount> {
        Ok(IntCount { value: varbit::read_uint(r)? as i64, delta: 0 })
    }

    fn read_first_bucket(r: &mut BitReader<'_>) -> Result<IntCount> {
        Ok(IntCount { value: varbit::read_int(r)?, delta: 0 })
    }

    fn read_next(count: &mut IntCount, r: &mut BitReader<'_>) -> Result<()> {
        count.delta = count.delta.wrapping_add(varbit::read_int(r)?);
        count.value = count.value.wrapping_add(count.delta);
        Ok(())
    }

    fn to_float(count: &IntCount) -> f64 {
        count.value as u64 as f64
    }

    /// The buckets hold the differences to the previous ones.
    fn buckets_to_floats(buckets: &[IntCount]) -> Vec<f64> {
        let sums = buckets.iter().scan(0.0, |sum, b| {
            *sum += b.value as f64;
            Some(*sum)
        });
        sums.collect()
    }
}

/// Floats, stored with the XOR encoding.
pub struct FloatKind;

impl Kind for FloatKind {
    type Count = XorValue;

    fn read_first_count(r: &mut BitReader<'_>) -> Result<XorValue> {
        Ok(XorValue::new(f64::from_bits(r.read_bits(64)?)))
    }

    fn read_first_bucket(r: &mut BitReader<'_>) -> Result<XorValue> {
        Self::read_first_count(r)
    }

    fn read_next(count: &mut XorValue, r: &mut BitReader<'_>) -> Result<()> {
        count.read(r)
    }

    fn to_float(count: &XorValue) -> f64 {
        count.value
    }

    fn buckets_to_floats(buckets: &[XorValue]) -> Vec<f64> {
        buckets.iter().map(|b| b.value).collect()
    }
}

/// What the histograms of a chunk have in common.
#[derive(Default)]
struct Layout {
    schema: i32,
    zero_threshold: f64,
    positive_spans: Vec<Span>,
    negative_spans: Vec<Span>,
    custom_values: Vec<f64>,
}

fn read_zero_threshold(r: &mut BitReader<'_>) -> Result<f64> {
    Ok(match r.read_bits(8)? {
        0 => 0.0,
        255 => f64::from_bits(r.read_bits(64)?),
        exp => ldexp(0.5, exp as i64 - 243),
    })
}

fn read_spans(r: &mut BitReader<'_>) -> Result<Vec<Span>> {
    let mut spans = Vec::new();
    for _ in 0..varbit::read_uint(r)? {
        let length = varbit::read_uint(r)? as u32;
        spans.push(Span { offset: varbit::read_int(r)? as i32, length });
    }
    Ok(spans)
}

fn read_custom_bound(r: &mut BitReader<'_>) -> Result<f64> {
    Ok(match varbit::read_uint(r)? {
        0 => f64::from_bits(r.read_bits(64)?),
        n => (n - 1) as f64 / 1000.0,
    })
}

impl Layout {
    fn read(r: &mut BitReader<'_>) -> Result<Layout> {
        let zero_threshold = read_zero_threshold(r)?;
        let schema = varbit::read_int(r)? as i32;
        let positive_spans = read_spans(r)?;
        let negative_spans = read_spans(r)?;
        let mut custom_values = Vec::new();
        if schema == CUSTOM_BUCKETS_SCHEMA {
            for _ in 0..varbit::read_uint(r)? {
                custom_values.push(read_custom_bound(r)?);
            }
        }
        check_schema(schema)?;
        Ok(Layout { schema, zero_threshold, positive_spans, negative_spans, custom_values })
    }
}

pub struct HistogramIter<'a, K: Kind> {
    r: BitReader<'a>,
    left: u16,
    num_read: u16,
    start_times: StartTimes,
    layout: Layout,
    pub t: i64,
    t_delta: i64,
    /// Is set once the first sample is read.
    counts: Option<Counts<K::Count>>,
}

struct Counts<C> {
    count: C,
    zero_count: C,
    sum: XorValue,
    positive: Vec<C>,
    negative: Vec<C>,
}

fn read_first_buckets<K: Kind>(r: &mut BitReader<'_>, spans: &[Span]) -> Result<Vec<K::Count>> {
    let count: u64 = spans.iter().map(|s| u64::from(s.length)).sum();
    // Every bucket takes at least a bit.
    if count > r.len() as u64 {
        return Err(eof());
    }
    (0..count).map(|_| K::read_first_bucket(r)).collect()
}

impl<'a, K: Kind> HistogramIter<'a, K> {
    pub fn new(data: &'a [u8], has_start_times: bool) -> Result<Self> {
        let (total, flags, rest) = split_header(data, HEADER_SIZE)?;
        let (left, start_times) = if has_start_times {
            (total & START_TIME_COUNT_MASK, StartTimes::new(flags[0]))
        } else {
            (total, StartTimes::default())
        };
        Ok(HistogramIter {
            r: BitReader::new(rest),
            left,
            num_read: 0,
            start_times,
            layout: Layout::default(),
            t: i64::MIN,
            t_delta: 0,
            counts: None,
        })
    }

    fn read_first(&mut self) -> Result<()> {
        let r = &mut self.r;
        self.layout = Layout::read(r)?;
        self.t = varbit::read_int(r)?;
        self.counts = Some(Counts {
            count: K::read_first_count(r)?,
            zero_count: K::read_first_count(r)?,
            sum: XorValue::new(f64::from_bits(r.read_bits(64)?)),
            positive: read_first_buckets::<K>(r, &self.layout.positive_spans)?,
            negative: read_first_buckets::<K>(r, &self.layout.negative_spans)?,
        });
        Ok(())
    }

    pub fn next(&mut self) -> Result<bool> {
        if self.left == 0 {
            return Ok(false);
        }
        match &mut self.counts {
            None => self.read_first()?,
            Some(c) => {
                let r = &mut self.r;
                self.t_delta = self.t_delta.wrapping_add(varbit::read_int(r)?);
                self.t = self.t.wrapping_add(self.t_delta);
                K::read_next(&mut c.count, r)?;
                K::read_next(&mut c.zero_count, r)?;
                c.sum.read(r)?;
                // A staleness marker has no buckets.
                if !is_stale_nan(c.sum.value) {
                    for bucket in c.positive.iter_mut().chain(&mut c.negative) {
                        K::read_next(bucket, r)?;
                    }
                }
            }
        }
        self.start_times.skip(&mut self.r, self.num_read)?;
        self.num_read += 1;
        self.left -= 1;
        Ok(true)
    }

    pub fn float_histogram(&self) -> Result<FloatHistogram> {
        let Some(c) = &self.counts else { bail!("no histogram was read") };
        if is_stale_nan(c.sum.value) {
            return Ok(FloatHistogram { sum: c.sum.value, ..FloatHistogram::default() });
        }
        FloatHistogram {
            schema: self.layout.schema,
            zero_threshold: self.layout.zero_threshold,
            zero_count: K::to_float(&c.zero_count),
            count: K::to_float(&c.count),
            sum: c.sum.value,
            positive_spans: self.layout.positive_spans.clone(),
            negative_spans: self.layout.negative_spans.clone(),
            positive_buckets: K::buckets_to_floats(&c.positive),
            negative_buckets: K::buckets_to_floats(&c.negative),
            custom_values: self.layout.custom_values.clone(),
        }
        .with_supported_schema()
    }
}
