//! `tsdb/encoding.Decbuf`: decodes the parts of index and tombstone files.

// Copyright The Prometheus Authors
// Licensed under the Apache License, Version 2.0, see LICENSE.
// Translated from Go to Rust and modified.

use anyhow::{Result, anyhow};
use esm_backup::crc32c;

pub fn invalid_size() -> anyhow::Error {
    anyhow!("invalid size")
}

/// The longest uvarint of a 32-bit number.
pub const MAX_UVARINT32_LEN: usize = 5;

/// Bytes which are consumed from the start.
#[derive(Clone, Copy)]
pub struct Decbuf<'a>(pub &'a [u8]);

/// Checks the CRC32 of `contents`, which are followed by it in the file.
fn split_checksum(data: &[u8], len: usize) -> Result<(&[u8], u32)> {
    let end = len.checked_add(4).ok_or_else(invalid_size)?;
    let (contents, sum) = data.get(..end).and_then(|d| d.split_last_chunk::<4>()).ok_or_else(invalid_size)?;
    Ok((contents, u32::from_be_bytes(*sum)))
}

fn check_sum(contents: &[u8], sum: u32) -> Result<()> {
    if crc32c(contents) == sum { Ok(()) } else { Err(anyhow!("invalid checksum")) }
}

impl<'a> Decbuf<'a> {
    /// The contents at `off`, which are preceded by their length in 4 bytes and followed by their checksum.
    pub fn at(file: &'a [u8], off: u64) -> Result<Decbuf<'a>> {
        let d = Decbuf::at_unchecked(file, off)?;
        let start = off as usize + 4;
        let (contents, sum) = split_checksum(&file[start..], d.0.len())?;
        check_sum(contents, sum)?;
        Ok(d)
    }

    /// Like [`at`](Self::at), but doesn't verify the checksum, which is slow for big tables.
    pub fn at_unchecked(file: &'a [u8], off: u64) -> Result<Decbuf<'a>> {
        let mut d = Decbuf(usize::try_from(off).ok().and_then(|off| file.get(off..)).ok_or_else(invalid_size)?);
        let len = d.be32()? as usize;
        Ok(Decbuf(split_checksum(d.0, len)?.0))
    }

    /// The contents at `off`, which are preceded by their length as uvarint and followed by their checksum.
    pub fn uvarint_at(file: &'a [u8], off: u64) -> Result<Decbuf<'a>> {
        let data = usize::try_from(off).ok().and_then(|off| file.get(off..)).ok_or_else(invalid_size)?;
        let mut head = Decbuf(data.get(..MAX_UVARINT32_LEN).ok_or_else(invalid_size)?);
        let len = head.uvarint().map_err(|_| anyhow!("invalid uvarint 0"))?;
        let contents = &data[MAX_UVARINT32_LEN - head.0.len()..];
        let (contents, sum) = split_checksum(contents, usize::try_from(len).map_err(|_| invalid_size())?)?;
        check_sum(contents, sum)?;
        Ok(Decbuf(contents))
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn skip(&mut self, n: usize) -> Result<()> {
        self.0 = self.0.get(n..).ok_or_else(invalid_size)?;
        Ok(())
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N]> {
        let (head, rest) = self.0.split_first_chunk::<N>().ok_or_else(invalid_size)?;
        self.0 = rest;
        Ok(*head)
    }

    pub fn byte(&mut self) -> Result<u8> {
        Ok(self.array::<1>()?[0])
    }

    pub fn be32(&mut self) -> Result<u32> {
        Ok(u32::from_be_bytes(self.array()?))
    }

    pub fn be64(&mut self) -> Result<u64> {
        Ok(u64::from_be_bytes(self.array()?))
    }

    pub fn uvarint(&mut self) -> Result<u64> {
        let mut x = 0u64;
        for (i, &b) in self.0.iter().enumerate().take(10) {
            if i == 9 && b > 1 {
                break;
            }
            x |= u64::from(b & 0x7f) << (7 * i);
            if b < 0x80 {
                self.0 = &self.0[i + 1..];
                return Ok(x);
            }
        }
        Err(invalid_size())
    }

    pub fn varint(&mut self) -> Result<i64> {
        let x = self.uvarint()?;
        Ok((x >> 1) as i64 ^ -((x & 1) as i64))
    }

    /// Bytes which are preceded by their length.
    pub fn uvarint_bytes(&mut self) -> Result<&'a [u8]> {
        let len = usize::try_from(self.uvarint()?).map_err(|_| invalid_size())?;
        let (head, rest) = self.0.split_at_checked(len).ok_or_else(invalid_size)?;
        self.0 = rest;
        Ok(head)
    }
}
