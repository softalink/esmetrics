//! Headers of blocks, which are stored in index blocks.
use anyhow::{Context, Result, anyhow, bail, ensure};
use esm_encoding::encoding::{
    self, MarshalType, marshal_var_int64, marshal_var_uint64, unmarshal_var_int64, unmarshal_var_uint64,
};
use esm_runtime::panicf;

use super::block::{MAX_BLOCK_SIZE, MAX_ROWS_PER_BLOCK};
use super::tsid::{MARSHALED_TSID_SIZE, Tsid};

/// The size of a marshaled [`BlockHeader`].
pub const MARSHALED_BLOCK_HEADER_SIZE: usize = MARSHALED_TSID_SIZE + 57;

/// The header of a time series block. Each block contains rows for a single time series sorted by timestamp.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BlockHeader {
    /// The series id. The block contains samples only for it.
    pub tsid: Tsid,
    /// The minimum timestamp in the block. It is the first one, since rows are sorted by timestamps.
    pub min_timestamp: i64,
    /// The maximum timestamp in the block.
    pub max_timestamp: i64,
    /// The first value in the block. It is stored here for better compression level of blocks with constant data.
    pub first_value: i64,
    /// The offset in bytes of the block with timestamps in the timestamps file.
    pub timestamps_block_offset: u64,
    /// The offset in bytes of the block with values in the values file.
    pub values_block_offset: u64,
    /// The size in bytes of the block with timestamps.
    pub timestamps_block_size: u32,
    /// The size in bytes of the block with values.
    pub values_block_size: u32,
    /// The number of rows in the block.
    pub rows_count: u32,
    /// The 10-base scale for values in the block.
    pub scale: i16,
    /// The marshal type used for packing timestamps.
    pub timestamps_marshal_type: MarshalType,
    /// The marshal type used for packing values.
    pub values_marshal_type: MarshalType,
    /// The number of significant bits when using [`MarshalType::NEAREST_DELTA2`] or [`MarshalType::NEAREST_DELTA`].
    /// 64 means that all the bits are significant, i.e. the compression is lossless.
    pub precision_bits: u8,
}

fn zigzag(v: i64) -> [u8; 8] {
    (((v << 1) ^ (v >> 63)) as u64).to_be_bytes()
}

/// Splits marshaled data into fixed-size fields.
struct Fields<'a>(&'a [u8]);

impl Fields<'_> {
    #[inline]
    fn next<const N: usize>(&mut self) -> [u8; N] {
        let Some((head, tail)) = self.0.split_first_chunk() else {
            panicf!("BUG: cannot read {N} bytes from {} bytes", self.0.len());
        };
        self.0 = tail;
        *head
    }

    #[inline]
    fn u64(&mut self) -> u64 {
        u64::from_be_bytes(self.next())
    }

    #[inline]
    fn u32(&mut self) -> u32 {
        u32::from_be_bytes(self.next())
    }

    #[inline]
    fn i64(&mut self) -> i64 {
        let u = self.u64();
        (u >> 1) as i64 ^ -((u & 1) as i64)
    }
}

impl BlockHeader {
    /// Returns true if `self` must be located before `src`.
    pub fn less(&self, src: &Self) -> bool {
        self.sort_key() < src.sort_key()
    }

    #[inline]
    pub(super) fn sort_key(&self) -> (Tsid, i64) {
        (self.tsid, self.min_timestamp)
    }

    /// Appends marshaled `self` to `dst`.
    pub fn marshal(&self, dst: &mut Vec<u8>) {
        let mut header = [0; MARSHALED_BLOCK_HEADER_SIZE];
        let (tsid, b) = header.split_at_mut(MARSHALED_TSID_SIZE);
        tsid.copy_from_slice(&self.tsid.to_bytes());
        b[..8].copy_from_slice(&zigzag(self.min_timestamp));
        b[8..16].copy_from_slice(&zigzag(self.max_timestamp));
        b[16..24].copy_from_slice(&zigzag(self.first_value));
        b[24..32].copy_from_slice(&self.timestamps_block_offset.to_be_bytes());
        b[32..40].copy_from_slice(&self.values_block_offset.to_be_bytes());
        b[40..44].copy_from_slice(&self.timestamps_block_size.to_be_bytes());
        b[44..48].copy_from_slice(&self.values_block_size.to_be_bytes());
        b[48..52].copy_from_slice(&self.rows_count.to_be_bytes());
        b[52..54].copy_from_slice(&(((self.scale << 1) ^ (self.scale >> 15)) as u16).to_be_bytes());
        b[54] = self.timestamps_marshal_type.0;
        b[55] = self.values_marshal_type.0;
        b[56] = self.precision_bits;
        dst.extend_from_slice(&header);
    }

    /// Unmarshals a header from `src` and returns it with the rest of `src`.
    pub fn unmarshal(src: &[u8]) -> Result<(Self, &[u8])> {
        let Some((b, tail)) = src.split_at_checked(MARSHALED_BLOCK_HEADER_SIZE) else {
            bail!("too short block header; got {} bytes; want {MARSHALED_BLOCK_HEADER_SIZE} bytes", src.len());
        };
        let mut f = Fields(b);
        let bh = Self {
            tsid: Tsid::from_bytes(&f.next::<MARSHALED_TSID_SIZE>()),
            min_timestamp: f.i64(),
            max_timestamp: f.i64(),
            first_value: f.i64(),
            timestamps_block_offset: f.u64(),
            values_block_offset: f.u64(),
            timestamps_block_size: f.u32(),
            values_block_size: f.u32(),
            rows_count: f.u32(),
            scale: encoding::unmarshal_int16(&f.next::<2>()),
            timestamps_marshal_type: MarshalType(f.next::<1>()[0]),
            values_marshal_type: MarshalType(f.next::<1>()[0]),
            precision_bits: f.next::<1>()[0],
        };
        bh.validate()?;
        Ok((bh, tail))
    }

    /// Appends the fields needed for the portable format of the block to `dst`.
    pub(super) fn marshal_portable(&self, dst: &mut Vec<u8>) {
        marshal_var_int64(dst, self.min_timestamp);
        marshal_var_int64(dst, self.max_timestamp);
        marshal_var_int64(dst, self.first_value);
        marshal_var_uint64(dst, u64::from(self.rows_count));
        marshal_var_int64(dst, i64::from(self.scale));
        dst.extend_from_slice(&[self.timestamps_marshal_type.0, self.values_marshal_type.0, self.precision_bits]);
    }

    /// Reverses [`Self::marshal_portable`]. The result must be validated by the caller.
    pub(super) fn unmarshal_portable(mut src: &[u8]) -> Result<(Self, &[u8])> {
        fn var_int64(src: &mut &[u8], name: &str) -> Result<i64> {
            let (v, n) = unmarshal_var_int64(src).ok_or_else(|| anyhow!("cannot unmarshal {name} from varint"))?;
            *src = &src[n..];
            Ok(v)
        }
        fn byte(src: &mut &[u8], name: &str) -> Result<u8> {
            let Some((&b, tail)) = src.split_first() else {
                bail!("cannot unmarshal {name} from {} bytes; need at least 1 bytes", src.len());
            };
            *src = tail;
            Ok(b)
        }

        let min_timestamp = var_int64(&mut src, "minTimestamp")?;
        let max_timestamp = var_int64(&mut src, "maxTimestamp")?;
        let first_value = var_int64(&mut src, "firstValue")?;
        let (rows_count, n) =
            unmarshal_var_uint64(src).ok_or_else(|| anyhow!("cannot unmarshal rowsCount from varuint"))?;
        src = &src[n..];
        let Ok(rows_count) = u32::try_from(rows_count) else {
            bail!("got too big rowsCount={rows_count}; it mustn't exceed {}", u32::MAX);
        };
        let scale = var_int64(&mut src, "scale")?;
        ensure!(scale >= i64::from(i16::MIN), "got too small scale={scale}; it mustn't be smaller than {}", i16::MIN);
        ensure!(scale <= i64::from(i16::MAX), "got too big scale={scale}; it mustn't exceed {}", i16::MAX);
        let bh = Self {
            min_timestamp,
            max_timestamp,
            first_value,
            rows_count,
            scale: scale as i16,
            timestamps_marshal_type: MarshalType(byte(&mut src, "marshalType for timestamps")?),
            values_marshal_type: MarshalType(byte(&mut src, "marshalType for values")?),
            precision_bits: byte(&mut src, "precisionBits for values")?,
            ..Self::default()
        };
        Ok((bh, src))
    }

    /// Checks the fields, which may be corrupted on disk.
    pub(super) fn validate(&self) -> Result<()> {
        ensure!(self.rows_count != 0, "RowsCount in block header cannot be zero");
        ensure!(
            self.rows_count as usize <= 2 * MAX_ROWS_PER_BLOCK,
            "too big RowsCount; got {}; cannot exceed {}",
            self.rows_count,
            2 * MAX_ROWS_PER_BLOCK
        );
        ensure!(
            self.max_timestamp >= self.min_timestamp,
            "MaxTimestamp cannot be smaller than MinTimestamp; got {} vs {}",
            self.max_timestamp,
            self.min_timestamp
        );
        encoding::check_marshal_type(self.timestamps_marshal_type).context("unsupported TimestampsMarshalType")?;
        encoding::check_marshal_type(self.values_marshal_type).context("unsupported ValuesMarshalType")?;
        if self.rows_count < 2 {
            for (name, mt) in [
                ("TimestampsMarshalType", self.timestamps_marshal_type),
                ("ValuesMarshalType", self.values_marshal_type),
            ] {
                ensure!(
                    !matches!(mt, MarshalType::NEAREST_DELTA2 | MarshalType::ZSTD_NEAREST_DELTA2),
                    "{name}={} requires RowsCount >= 2; got {}",
                    mt.0,
                    self.rows_count
                );
            }
        }
        encoding::check_precision_bits(self.precision_bits)?;
        for (name, size) in
            [("TimestampsBlockSize", self.timestamps_block_size), ("ValuesBlockSize", self.values_block_size)]
        {
            ensure!(
                size as usize <= 2 * MAX_BLOCK_SIZE,
                "too big {name}; got {size}; cannot exceed {}",
                2 * MAX_BLOCK_SIZE
            );
        }
        Ok(())
    }
}

/// Unmarshals all the headers from `src`, which must hold `block_headers_count` headers sorted by [`Tsid`].
pub(super) fn unmarshal_block_headers(mut src: &[u8], block_headers_count: usize) -> Result<Vec<BlockHeader>> {
    if block_headers_count == 0 {
        panicf!("BUG: blockHeadersCount must be greater than zero; got {block_headers_count}");
    }
    let mut bhs = Vec::with_capacity(src.len() / MARSHALED_BLOCK_HEADER_SIZE);
    while !src.is_empty() {
        let (bh, tail) = BlockHeader::unmarshal(src).context("cannot unmarshal block header")?;
        bhs.push(bh);
        src = tail;
    }
    ensure!(
        bhs.len() == block_headers_count,
        "invalid number of block headers found: {}; want {block_headers_count} block headers",
        bhs.len()
    );
    ensure!(
        bhs.is_sorted_by_key(|bh| bh.tsid),
        "block headers must be sorted by tsid; unmarshaled unsorted block headers: {bhs:?}"
    );
    Ok(bhs)
}

#[cfg(test)]
mod tests;
