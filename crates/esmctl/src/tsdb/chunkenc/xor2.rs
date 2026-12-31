//! The XOR2 encoding of floats: XOR with common control bits of timestamps and values, and with start timestamps.

// Copyright The Prometheus Authors
// Licensed under the Apache License, Version 2.0, see LICENSE.
// Translated from Go to Rust and modified.

use anyhow::Result;
use esm_encoding::decimal::{STALE_NAN, is_stale_nan};

use super::start_time::StartTimes;
use super::xor::XorValue;
use super::{BitReader, split_header};

const HEADER_SIZE: usize = 3;

pub struct Xor2Iter<'a> {
    r: BitReader<'a>,
    left: u16,
    num_read: u16,
    start_times: StartTimes,
    pub t: i64,
    delta: i64,
    pub value: f64,
    /// Holds the last value which isn't a staleness marker.
    baseline: XorValue,
}

impl<'a> Xor2Iter<'a> {
    pub fn new(data: &'a [u8]) -> Result<Self> {
        let (total, header, rest) = split_header(data, HEADER_SIZE)?;
        Ok(Xor2Iter {
            r: BitReader::new(rest),
            left: total,
            num_read: 0,
            start_times: StartTimes::new(header[0]),
            t: 0,
            delta: 0,
            value: 0.0,
            baseline: XorValue::default(),
        })
    }

    /// Reads a delta of deltas with the usual two's complement, unlike in the other encodings.
    fn read_delta_of_delta(&mut self, size: u32) -> Result<()> {
        let unused = 64 - size;
        let bits = self.r.read_bits(size)?;
        self.delta = self.delta.wrapping_add((bits << unused) as i64 >> unused);
        Ok(())
    }

    fn read_value(&mut self) -> Result<()> {
        match self.r.read_ones(3)? {
            0 => {}
            1 => self.baseline.read_significant_bits(&mut self.r)?,
            2 => self.baseline.read_new_window(&mut self.r)?,
            _ => {
                self.value = STALE_NAN;
                return Ok(());
            }
        }
        self.value = self.baseline.value;
        Ok(())
    }

    fn read_changed_value(&mut self) -> Result<()> {
        if self.r.read_bit()? {
            self.baseline.read_new_window(&mut self.r)?;
        } else {
            self.baseline.read_significant_bits(&mut self.r)?;
        }
        self.value = self.baseline.value;
        Ok(())
    }

    pub fn next(&mut self) -> Result<bool> {
        if self.left == 0 {
            return Ok(false);
        }
        if self.num_read == 0 {
            self.t = self.r.read_varint()?;
            self.value = f64::from_bits(self.r.read_bits(64)?);
            if !is_stale_nan(self.value) {
                self.baseline.value = self.value;
            }
        } else if self.num_read == 1 {
            self.delta = self.r.read_uvarint()? as i64;
            self.t = self.t.wrapping_add(self.delta);
            self.read_value()?;
        } else {
            let control = self.r.read_ones(5)?;
            match control {
                2 => self.read_delta_of_delta(13)?,
                3 => self.read_delta_of_delta(20)?,
                4 => self.read_delta_of_delta(64)?,
                _ => {}
            }
            self.t = self.t.wrapping_add(self.delta);
            match control {
                0 => self.value = self.baseline.value,
                1 => self.read_changed_value()?,
                5 => self.value = STALE_NAN,
                _ => self.read_value()?,
            }
        }
        self.start_times.skip(&mut self.r, self.num_read)?;
        self.num_read += 1;
        self.left -= 1;
        Ok(true)
    }
}
