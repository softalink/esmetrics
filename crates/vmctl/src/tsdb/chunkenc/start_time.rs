//! The start timestamps which follow the samples in some encodings. Nothing uses them here, but they must be skipped.

// Copyright The Prometheus Authors
// Licensed under the Apache License, Version 2.0, see LICENSE.
// Translated from Go to Rust and modified.

use anyhow::Result;

use super::{BitReader, varbit};

#[derive(Default)]
pub struct StartTimes {
    /// The start timestamp of the first sample is stored.
    is_first_known: bool,
    /// The number of the first sample with another start timestamp; 0 if there is none.
    first_change_on: u16,
}

impl StartTimes {
    pub fn new(header: u8) -> Self {
        StartTimes { is_first_known: header & 0x80 != 0, first_change_on: u16::from(header & 0x7f) }
    }

    /// Skips the start timestamp of the sample `index`, which has just been read.
    pub fn skip(&self, r: &mut BitReader<'_>, index: u16) -> Result<()> {
        if index == 0 {
            if self.is_first_known {
                r.read_varint()?;
            }
        } else if self.first_change_on > 0 && index >= self.first_change_on {
            varbit::read_int(r)?;
        }
        Ok(())
    }
}
