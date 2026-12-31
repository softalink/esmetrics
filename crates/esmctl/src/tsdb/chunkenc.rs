//! `tsdb/chunkenc` of Prometheus: the encodings of chunks. Only reading is ported.

// Copyright The Prometheus Authors
// Licensed under the Apache License, Version 2.0, see LICENSE.
// Translated from Go to Rust and modified.

mod bitreader;
mod histogram;
mod start_time;
mod varbit;
mod xor;
mod xor2;

use anyhow::{Result, bail};

use super::histogram::FloatHistogram;
use bitreader::BitReader;
use histogram::{CountKind, FloatKind, HistogramIter};
use xor::XorIter;
use xor2::Xor2Iter;

pub const XOR: u8 = 1;
pub const HISTOGRAM: u8 = 2;
pub const FLOAT_HISTOGRAM: u8 = 3;
const XOR2: u8 = 4;
const HISTOGRAM_ST: u8 = 5;
const FLOAT_HISTOGRAM_ST: u8 = 6;

/// `%q` of a Go `Encoding`.
fn encoding_name(encoding: u8) -> &'static str {
    match encoding {
        0 => "none",
        XOR => "XOR",
        HISTOGRAM => "histogram",
        FLOAT_HISTOGRAM => "floathistogram",
        XOR2 => "XOR2",
        HISTOGRAM_ST => "histogramST",
        FLOAT_HISTOGRAM_ST => "floathistogramST",
        _ => "<unknown>",
    }
}

/// The type of a sample.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ValueType {
    Float,
    Histogram,
}

/// The decoder of the samples of a chunk.
pub enum ChunkIter<'a> {
    /// Has no samples.
    Empty,
    Xor(XorIter<'a>),
    Xor2(Xor2Iter<'a>),
    Histogram(Box<HistogramIter<'a, CountKind>>),
    FloatHistogram(Box<HistogramIter<'a, FloatKind>>),
}

/// The big-endian number of samples and the rest of the chunk.
fn split_header(data: &[u8], header_size: usize) -> Result<(u16, &[u8], &[u8])> {
    // Go panics for shorter chunks.
    let Some((header, rest)) = data.split_at_checked(header_size) else { bail!("invalid chunk size {}", data.len()) };
    Ok((u16::from_be_bytes([header[0], header[1]]), &header[2..], rest))
}

impl<'a> ChunkIter<'a> {
    /// `chunkenc.FromData` and `Chunk.Iterator`
    pub fn new(encoding: u8, data: &'a [u8]) -> Result<ChunkIter<'a>> {
        Ok(match encoding {
            XOR => ChunkIter::Xor(XorIter::new(data)?),
            XOR2 => ChunkIter::Xor2(Xor2Iter::new(data)?),
            HISTOGRAM => ChunkIter::Histogram(Box::new(HistogramIter::new(data, false)?)),
            HISTOGRAM_ST => ChunkIter::Histogram(Box::new(HistogramIter::new(data, true)?)),
            FLOAT_HISTOGRAM => ChunkIter::FloatHistogram(Box::new(HistogramIter::new(data, false)?)),
            FLOAT_HISTOGRAM_ST => ChunkIter::FloatHistogram(Box::new(HistogramIter::new(data, true)?)),
            _ => bail!("invalid chunk encoding {:?}", encoding_name(encoding)),
        })
    }

    /// Advances to the next sample. The iterator must not be used after an error.
    pub fn next(&mut self) -> Result<Option<ValueType>> {
        Ok(match self {
            ChunkIter::Empty => None,
            ChunkIter::Xor(it) => it.next()?.then_some(ValueType::Float),
            ChunkIter::Xor2(it) => it.next()?.then_some(ValueType::Float),
            ChunkIter::Histogram(it) => it.next()?.then_some(ValueType::Histogram),
            ChunkIter::FloatHistogram(it) => it.next()?.then_some(ValueType::Histogram),
        })
    }

    pub fn timestamp(&self) -> i64 {
        match self {
            ChunkIter::Empty => i64::MIN,
            ChunkIter::Xor(it) => it.t,
            ChunkIter::Xor2(it) => it.t,
            ChunkIter::Histogram(it) => it.t,
            ChunkIter::FloatHistogram(it) => it.t,
        }
    }

    /// The value of a [`ValueType::Float`].
    pub fn value(&self) -> f64 {
        match self {
            ChunkIter::Xor(it) => it.xor.value,
            ChunkIter::Xor2(it) => it.value,
            _ => f64::NAN,
        }
    }

    /// The value of a [`ValueType::Histogram`].
    pub fn float_histogram(&self) -> Result<FloatHistogram> {
        match self {
            ChunkIter::Histogram(it) => it.float_histogram(),
            ChunkIter::FloatHistogram(it) => it.float_histogram(),
            _ => bail!("the sample isn't a histogram"),
        }
    }
}

#[cfg(test)]
mod tests;
