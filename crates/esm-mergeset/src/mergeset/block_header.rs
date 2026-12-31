//! Headers of blocks, which are stored in index blocks.
use anyhow::{Context, Result, ensure};
use esm_cache::blockcache;
use esm_encoding::encoding;
use esm_runtime::panicf;

use super::encoding::{Item, MAX_INMEMORY_BLOCK_SIZE, MarshalType};

/// Reads fields from the marshaled data of index blocks and of the metaindex.
pub(super) struct Decoder<'a> {
    pub(super) src: &'a [u8],
    pub(super) pos: usize,
}

impl Decoder<'_> {
    /// Returns the location of a byte string in `src`.
    pub(super) fn bytes(&mut self, name: &str) -> Result<Item> {
        let (b, n) =
            encoding::unmarshal_bytes(&self.src[self.pos..]).with_context(|| format!("cannot unmarshal {name}"))?;
        self.pos += n;
        // Item offsets are 32-bit; index blocks and the metaindex are much smaller.
        let end = u32::try_from(self.pos).with_context(|| format!("too big offset of {name}"))?;
        Ok(Item { start: end - b.len() as u32, end })
    }

    fn fixed<const N: usize>(&mut self, name: &str) -> Result<&[u8; N]> {
        let tail = &self.src[self.pos..];
        let b = tail
            .first_chunk::<N>()
            .with_context(|| format!("cannot unmarshal {name} from {} bytes; need at least {N} bytes", tail.len()))?;
        self.pos += N;
        Ok(b)
    }

    pub(super) fn u8(&mut self, name: &str) -> Result<u8> {
        Ok(self.fixed::<1>(name)?[0])
    }

    pub(super) fn u32(&mut self, name: &str) -> Result<u32> {
        Ok(encoding::unmarshal_uint32(self.fixed::<4>(name)?))
    }

    pub(super) fn u64(&mut self, name: &str) -> Result<u64> {
        Ok(encoding::unmarshal_uint64(self.fixed::<8>(name)?))
    }
}

/// A header of a block. The byte strings are located in the buffer of the [`IndexBlock`].
#[derive(Clone, Copy, Debug)]
pub(super) struct BlockHeader {
    /// The common prefix of all the items in the block.
    pub(super) common_prefix: Item,
    pub(super) first_item: Item,
    pub(super) marshal_type: MarshalType,
    /// The number of items in the block, including the first one.
    pub(super) items_count: u32,
    pub(super) items_block_offset: u64,
    pub(super) lens_block_offset: u64,
    pub(super) items_block_size: u32,
    pub(super) lens_block_size: u32,
}

impl BlockHeader {
    /// Appends the header to `dst`. The locations of the byte strings are ignored in favor of the arguments.
    pub(super) fn marshal(&self, dst: &mut Vec<u8>, common_prefix: &[u8], first_item: &[u8]) {
        encoding::marshal_bytes(dst, common_prefix);
        encoding::marshal_bytes(dst, first_item);
        dst.push(self.marshal_type as u8);
        encoding::marshal_uint32(dst, self.items_count);
        encoding::marshal_uint64(dst, self.items_block_offset);
        encoding::marshal_uint64(dst, self.lens_block_offset);
        encoding::marshal_uint32(dst, self.items_block_size);
        encoding::marshal_uint32(dst, self.lens_block_size);
    }

    fn unmarshal(d: &mut Decoder<'_>) -> Result<Self> {
        let bh = Self {
            common_prefix: d.bytes("commonPrefix")?,
            first_item: d.bytes("firstItem")?,
            marshal_type: d.u8("marshalType")?.try_into().context("unexpected marshalType")?,
            items_count: d.u32("itemsCount")?,
            items_block_offset: d.u64("itemsBlockOffset")?,
            lens_block_offset: d.u64("lensBlockOffset")?,
            items_block_size: d.u32("itemsBlockSize")?,
            lens_block_size: d.u32("lensBlockSize")?,
        };
        ensure!(bh.items_count > 0, "itemsCount must be bigger than 0; got {}", bh.items_count);
        ensure!(
            bh.items_block_size as usize <= 2 * MAX_INMEMORY_BLOCK_SIZE,
            "too big itemsBlockSize; got {}; cannot exceed {}",
            bh.items_block_size,
            2 * MAX_INMEMORY_BLOCK_SIZE
        );
        ensure!(
            bh.lens_block_size as usize <= 2 * 8 * MAX_INMEMORY_BLOCK_SIZE,
            "too big lensBlockSize; got {}; cannot exceed {}",
            bh.lens_block_size,
            2 * 8 * MAX_INMEMORY_BLOCK_SIZE
        );
        Ok(bh)
    }
}

/// A decoded index block.
#[derive(Default)]
pub(super) struct IndexBlock {
    pub(super) bhs: Vec<BlockHeader>,
    /// Holds the byte strings referred to by `bhs`.
    buf: Vec<u8>,
}

impl blockcache::Block for IndexBlock {
    fn size_bytes(&self) -> usize {
        size_of::<Self>() + self.bhs.capacity() * size_of::<BlockHeader>() + self.buf.capacity()
    }
}

impl IndexBlock {
    pub(super) fn reset(&mut self) {
        self.bhs.clear();
        self.buf.clear();
    }

    pub(super) fn first_item(&self, bh: &BlockHeader) -> &[u8] {
        bh.first_item.bytes(&self.buf)
    }

    pub(super) fn common_prefix(&self, bh: &BlockHeader) -> &[u8] {
        bh.common_prefix.bytes(&self.buf)
    }

    /// Decodes `block_headers_count` headers, which must be sorted by the first item, from `packed`.
    pub(super) fn unmarshal(&mut self, packed: &[u8], block_headers_count: u32) -> Result<()> {
        if block_headers_count == 0 {
            panicf!("BUG: blockHeadersCount must be greater than 0; got {block_headers_count}");
        }
        self.reset();
        encoding::decompress_zstd(&mut self.buf, packed).context("cannot decompress index block")?;
        let mut d = Decoder { src: &self.buf, pos: 0 };
        for i in 0..block_headers_count {
            let bh = BlockHeader::unmarshal(&mut d)
                .with_context(|| format!("cannot unmarshal block header #{i} out of {block_headers_count}"))?;
            self.bhs.push(bh);
        }
        let tail_len = self.buf.len() - d.pos;
        ensure!(
            tail_len == 0,
            "unexpected non-zero tail left after unmarshaling {block_headers_count} block headers; len(tail)={tail_len}"
        );
        ensure!(
            self.bhs.is_sorted_by_key(|bh| bh.first_item.bytes(&self.buf)),
            "block headers must be sorted by firstItem"
        );
        Ok(())
    }
}
