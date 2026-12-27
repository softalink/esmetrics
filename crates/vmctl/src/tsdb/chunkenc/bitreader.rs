//! `bstreamReader`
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
