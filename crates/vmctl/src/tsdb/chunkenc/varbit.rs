//! Integers with a length prefix, as they are stored in histogram chunks.

// Copyright The Prometheus Authors
// Licensed under the Apache License, Version 2.0, see LICENSE.
// Translated from Go to Rust and modified.

use anyhow::Result;

use super::BitReader;

/// The sizes of the values by the number of ones in the prefix.
const SIZES: [u32; 9] = [0, 3, 6, 9, 12, 18, 25, 56, 64];

/// Interprets the lowest `size` bits as a number between `-(2^(size-1) - 1)` and `2^(size-1)`.
pub fn sign_extend(bits: u64, size: u32) -> i64 {
    if size < 64 && bits > 1 << (size - 1) { bits.wrapping_sub(1 << size) as i64 } else { bits as i64 }
}

pub fn read_int(r: &mut BitReader<'_>) -> Result<i64> {
    let size = SIZES[r.read_ones(8)? as usize];
    if size == 0 { Ok(0) } else { Ok(sign_extend(r.read_bits(size)?, size)) }
}

pub fn read_uint(r: &mut BitReader<'_>) -> Result<u64> {
    let size = SIZES[r.read_ones(8)? as usize];
    if size == 0 { Ok(0) } else { r.read_bits(size) }
}
