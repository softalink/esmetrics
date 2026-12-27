//! The XOR encoding of floats, which is the one of Facebook's Gorilla with other sizes of the timestamp deltas.
use anyhow::Result;

use super::varbit::sign_extend;
use super::{BitReader, split_header};

const HEADER_SIZE: usize = 2;

/// A float which is stored as the difference to the previous one.
#[derive(Clone, Copy, Debug, Default)]
pub struct XorValue {
    pub value: f64,
    pub leading: u8,
    pub trailing: u8,
}

impl XorValue {
    pub fn new(value: f64) -> Self {
        XorValue { value, ..XorValue::default() }
    }

    /// Applies the significant bits with the current number of leading and trailing zeros.
    pub fn read_significant_bits(&mut self, r: &mut BitReader<'_>) -> Result<()> {
        // The numbers of zeros wrap around in invalid chunks, but the size is always the one which was read.
        let size = 64u8.wrapping_sub(self.leading).wrapping_sub(self.trailing);
        let bits = r.read_bits(u32::from(size))?;
        self.value = f64::from_bits(self.value.to_bits() ^ bits.unbounded_shl(u32::from(self.trailing)));
        Ok(())
    }

    /// Reads new numbers of zeros and the significant bits.
    pub fn read_new_window(&mut self, r: &mut BitReader<'_>) -> Result<()> {
        self.leading = r.read_bits(5)? as u8;
        // 64 doesn't fit into 6 bits, so it is stored as 0.
        let size = match r.read_bits(6)? as u8 {
            0 => 64,
            size => size,
        };
        self.trailing = 64u8.wrapping_sub(self.leading).wrapping_sub(size);
        self.read_significant_bits(r)
    }

    #[inline]
    pub fn read(&mut self, r: &mut BitReader<'_>) -> Result<()> {
        match r.read_ones(2)? {
            0 => Ok(()),
            1 => self.read_significant_bits(r),
            _ => self.read_new_window(r),
        }
    }
}

pub struct XorIter<'a> {
    r: BitReader<'a>,
    left: u16,
    num_read: u16,
    pub t: i64,
    delta: i64,
    pub xor: XorValue,
}

impl<'a> XorIter<'a> {
    pub fn new(data: &'a [u8]) -> Result<Self> {
        let (total, _, rest) = split_header(data, HEADER_SIZE)?;
        Ok(XorIter {
            r: BitReader::new(rest),
            left: total,
            num_read: 0,
            t: i64::MIN,
            delta: 0,
            xor: XorValue::default(),
        })
    }

    pub fn next(&mut self) -> Result<bool> {
        if self.left == 0 {
            return Ok(false);
        }
        match self.num_read {
            0 => {
                self.t = self.r.read_varint()?;
                self.xor.value = f64::from_bits(self.r.read_bits(64)?);
            }
            1 => {
                self.delta = self.r.read_uvarint()? as i64;
                self.t = self.t.wrapping_add(self.delta);
                self.xor.read(&mut self.r)?;
            }
            _ => {
                let size = [0, 14, 17, 20, 64][self.r.read_ones(4)? as usize];
                if size != 0 {
                    let delta_of_delta = sign_extend(self.r.read_bits(size)?, size);
                    self.delta = self.delta.wrapping_add(delta_of_delta);
                }
                self.t = self.t.wrapping_add(self.delta);
                self.xor.read(&mut self.r)?;
            }
        }
        self.num_read += 1;
        self.left -= 1;
        Ok(true)
    }
}
