//! Rows of the metaindex, which point to index blocks.
use anyhow::{Context, Result, ensure};
use esm_encoding::encoding::{self, unmarshal_int64, unmarshal_uint32, unmarshal_uint64};

use super::block::MAX_BLOCK_SIZE;
use super::block_header::BlockHeader;
use super::tsid::{MARSHALED_TSID_SIZE, Tsid};

/// A single metaindex row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MetaindexRow {
    /// The first series id in the corresponding index block.
    pub tsid: Tsid,
    /// The minimum timestamp in the index block.
    pub min_timestamp: i64,
    /// The maximum timestamp in the index block.
    pub max_timestamp: i64,
    /// The offset of the index block in the index file.
    pub index_block_offset: u64,
    /// The number of block headers in the index block.
    pub block_headers_count: u32,
    /// The size of the compressed index block.
    pub index_block_size: u32,
}

impl Default for MetaindexRow {
    fn default() -> Self {
        Self {
            tsid: Tsid::default(),
            min_timestamp: i64::MAX,
            max_timestamp: i64::MIN,
            index_block_offset: 0,
            block_headers_count: 0,
            index_block_size: 0,
        }
    }
}

const MARSHALED_SIZE: usize = MARSHALED_TSID_SIZE + 4 + 8 + 8 + 8 + 4;

impl MetaindexRow {
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Registers `bh` in the row.
    #[inline]
    pub fn register_block_header(&mut self, bh: &BlockHeader) {
        self.block_headers_count += 1;
        if self.block_headers_count == 1 {
            self.tsid = bh.tsid;
        }
        self.min_timestamp = self.min_timestamp.min(bh.min_timestamp);
        self.max_timestamp = self.max_timestamp.max(bh.max_timestamp);
    }

    /// Appends marshaled `self` to `dst`.
    pub fn marshal(&self, dst: &mut Vec<u8>) {
        self.tsid.marshal(dst);
        encoding::marshal_uint32(dst, self.block_headers_count);
        encoding::marshal_int64(dst, self.min_timestamp);
        encoding::marshal_int64(dst, self.max_timestamp);
        encoding::marshal_uint64(dst, self.index_block_offset);
        encoding::marshal_uint32(dst, self.index_block_size);
    }

    /// Unmarshals a row from `src` and returns it with the rest of `src`.
    pub fn unmarshal(src: &[u8]) -> Result<(Self, &[u8])> {
        ensure!(
            src.len() >= MARSHALED_SIZE,
            "cannot unmarshal metaindexRow from {} bytes; want at least {MARSHALED_SIZE} bytes",
            src.len()
        );
        let (tsid, src) = Tsid::unmarshal(src).context("cannot unmarshal TSID")?;
        let mr = Self {
            tsid,
            block_headers_count: unmarshal_uint32(src),
            min_timestamp: unmarshal_int64(&src[4..]),
            max_timestamp: unmarshal_int64(&src[12..]),
            index_block_offset: unmarshal_uint64(&src[20..]),
            index_block_size: unmarshal_uint32(&src[28..]),
        };
        ensure!(mr.block_headers_count > 0, "BlockHeadersCount must be greater than 0");
        ensure!(
            mr.index_block_size as usize <= 2 * MAX_BLOCK_SIZE,
            "too big IndexBlockSize; got {}; cannot exceed {}",
            mr.index_block_size,
            2 * MAX_BLOCK_SIZE
        );
        Ok((mr, &src[32..]))
    }
}

/// Unmarshals all the rows from the contents of the metaindex file. The result is sorted and non-empty.
pub(super) fn unmarshal_metaindex_rows(compressed_data: &[u8]) -> Result<Vec<MetaindexRow>> {
    let mut data = Vec::new();
    encoding::decompress_zstd(&mut data, compressed_data).context("cannot decompress metaindex rows")?;
    let mut mrs = Vec::with_capacity(data.len() / MARSHALED_SIZE);
    let mut src = &data[..];
    while !src.is_empty() {
        let (mr, tail) = MetaindexRow::unmarshal(src)
            .with_context(|| format!("cannot unmarshal metaindexRow #{} from metaindex data", mrs.len() + 1))?;
        mrs.push(mr);
        src = tail;
    }
    ensure!(!mrs.is_empty(), "expecting non-zero metaindex rows; got zero");
    ensure!(mrs.is_sorted_by_key(|mr| mr.tsid), "metaindexRow values must be sorted by TSID; got {mrs:?}");
    Ok(mrs)
}

#[cfg(test)]
mod tests;
