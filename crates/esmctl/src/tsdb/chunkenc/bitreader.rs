//! `bstreamReader`

// Translated from tsdb/chunkenc/bstream.go of Prometheus to Rust and modified. The original has these notices:
//
// Copyright The Prometheus Authors
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
// http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.
//
// The code in this file was largely written by Damian Gryski as part of
// https://github.com/dgryski/go-tsz and published under the license below.
// It received minor modifications to suit Prometheus's needs.
//
// Copyright (c) 2015,2016 Damian Gryski <damian@gryski.com>
// All rights reserved.
//
// Redistribution and use in source and binary forms, with or without
// modification, are permitted provided that the following conditions are met:
//
// * Redistributions of source code must retain the above copyright notice,
// this list of conditions and the following disclaimer.
//
// * Redistributions in binary form must reproduce the above copyright notice,
// this list of conditions and the following disclaimer in the documentation
// and/or other materials provided with the distribution.
//
// THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS" AND
// ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE IMPLIED
// WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE
// DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT HOLDER OR CONTRIBUTORS BE LIABLE
// FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL
// DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR
// SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER
// CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY,
// OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
// OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.

use anyhow::{Result, anyhow};

pub fn eof() -> anyhow::Error {
    anyhow!("EOF")
}

/// Reads bits, starting with the most significant ones of each byte.
pub struct BitReader<'a> {
    rest: &'a [u8],
    /// The `valid` lowest bits aren't consumed yet.
    buffer: u64,
    valid: u32,
}

/// The `n` lowest bits.
fn mask(n: u32) -> u64 {
    if n >= 64 { u64::MAX } else { (1 << n) - 1 }
}

impl<'a> BitReader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        BitReader { rest: data, buffer: 0, valid: 0 }
    }

    /// The number of the bits left.
    pub fn len(&self) -> usize {
        self.rest.len() * 8 + self.valid as usize
    }

    fn refill(&mut self) {
        if let Some((chunk, rest)) = self.rest.split_first_chunk::<8>() {
            self.buffer = u64::from_be_bytes(*chunk);
            self.valid = 64;
            self.rest = rest;
            return;
        }
        self.buffer = self.rest.iter().fold(0, |acc, &b| acc << 8 | u64::from(b));
        self.valid = self.rest.len() as u32 * 8;
        self.rest = &[];
    }

    /// Reads up to 64 bits.
    #[inline]
    pub fn read_bits(&mut self, n: u32) -> Result<u64> {
        if n <= self.valid {
            self.valid -= n;
            // `valid` is below 64 here, unless `n` is 0, which nothing reads.
            return Ok(self.buffer.unbounded_shr(self.valid) & mask(n));
        }
        self.read_bits_slow(n)
    }

    #[cold]
    fn read_bits_slow(&mut self, n: u32) -> Result<u64> {
        let high = self.buffer & mask(self.valid);
        let left = n - self.valid;
        self.refill();
        if self.valid < left {
            return Err(eof());
        }
        self.valid -= left;
        let low = self.buffer.unbounded_shr(self.valid) & mask(left);
        Ok(high.unbounded_shl(left) | low)
    }

    #[inline]
    pub fn read_bit(&mut self) -> Result<bool> {
        Ok(self.read_bits(1)? == 1)
    }

    /// Reads ones up to a zero, which is consumed too, but at most `max` bits. Returns the number of the ones.
    #[inline]
    pub fn read_ones(&mut self, max: u32) -> Result<u32> {
        for n in 0..max {
            if !self.read_bit()? {
                return Ok(n);
            }
        }
        Ok(max)
    }

    /// `binary.ReadUvarint`
    pub fn read_uvarint(&mut self) -> Result<u64> {
        let mut x = 0u64;
        for i in 0..10 {
            let b = self.read_bits(8).map_err(|e| if i > 0 { anyhow!("unexpected EOF") } else { e })?;
            if i == 9 && b > 1 {
                break;
            }
            x |= (b & 0x7f) << (7 * i);
            if b < 0x80 {
                return Ok(x);
            }
        }
        Err(anyhow!("binary: varint overflows a 64-bit integer"))
    }

    /// `binary.ReadVarint`
    pub fn read_varint(&mut self) -> Result<i64> {
        let x = self.read_uvarint()?;
        Ok((x >> 1) as i64 ^ -((x & 1) as i64))
    }
}
