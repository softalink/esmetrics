//! The metaindex, which describes index blocks.
use anyhow::{Context, Result, ensure};
use esm_encoding::encoding;

use super::block_header::Decoder;
use super::block_stream_writer::MAX_INDEX_BLOCK_SIZE;
use super::encoding::Item;

/// Describes an index block.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct MetaindexRow {
    /// The first item in the first block, located in the buffer of [`MetaindexRows`].
    first_item: Item,
    /// The number of block headers in the index block.
    pub(super) block_headers_count: u32,
    /// The offset of the block in the index file.
    pub(super) index_block_offset: u64,
    /// The size of the block in the index file.
    pub(super) index_block_size: u32,
}

impl MetaindexRow {
    /// Appends the row to `dst`. The location of the first item is ignored in favor of the argument.
    pub(super) fn marshal(&self, dst: &mut Vec<u8>, first_item: &[u8]) {
        encoding::marshal_bytes(dst, first_item);
        encoding::marshal_uint32(dst, self.block_headers_count);
        encoding::marshal_uint64(dst, self.index_block_offset);
        encoding::marshal_uint32(dst, self.index_block_size);
    }

    fn unmarshal(d: &mut Decoder<'_>) -> Result<Self> {
        let mr = Self {
            first_item: d.bytes("firstItem")?,
            block_headers_count: d.u32("blockHeadersCount")?,
            index_block_offset: d.u64("indexBlockOffset")?,
            index_block_size: d.u32("indexBlockSize")?,
        };
        ensure!(mr.block_headers_count > 0, "blockHeadersCount must be bigger than 0; got {}", mr.block_headers_count);
        // The size can exceed MAX_INDEX_BLOCK_SIZE, since a header with the common prefix and the
        // first item, each of the maximum length, must fit there.
        ensure!(
            mr.index_block_size as usize <= 4 * MAX_INDEX_BLOCK_SIZE,
            "too big indexBlockSize: {}; cannot exceed {}",
            mr.index_block_size,
            4 * MAX_INDEX_BLOCK_SIZE
        );
        Ok(mr)
    }
}

/// The metaindex of a part, which is always kept in memory.
pub(super) struct MetaindexRows {
    pub(super) rows: Vec<MetaindexRow>,
    buf: Vec<u8>,
}

impl MetaindexRows {
    pub(super) fn unmarshal(compressed_data: &[u8]) -> Result<Self> {
        let mut buf = Vec::new();
        encoding::decompress_zstd(&mut buf, compressed_data).context("cannot decompress metaindex data")?;
        let mut rows = Vec::new();
        let mut d = Decoder { src: &buf, pos: 0 };
        while d.pos < buf.len() {
            let mr = MetaindexRow::unmarshal(&mut d)
                .with_context(|| format!("cannot unmarshal metaindexRow #{} from metaindex data", rows.len() + 1))?;
            rows.push(mr);
        }
        rows.shrink_to_fit();
        ensure!(!rows.is_empty(), "expecting non-zero metaindex rows; got zero");
        ensure!(
            rows.is_sorted_by_key(|mr| mr.first_item.bytes(&buf)),
            "metaindex {} rows aren't sorted by firstItem",
            rows.len()
        );
        Ok(Self { rows, buf })
    }

    pub(super) fn first_item(&self, mr: &MetaindexRow) -> &[u8] {
        mr.first_item.bytes(&self.buf)
    }

    pub(super) fn size_bytes(&self) -> usize {
        self.rows.capacity() * size_of::<MetaindexRow>() + self.buf.capacity()
    }
}
