//! Sequential reading of the blocks of a part.
use std::fmt;

use anyhow::{Context, Result, bail};
use esm_fs::filestream::{ParallelFileOpener, Reader};
use esm_fs::fs;
use esm_runtime::panicf;
use esm_util::bytesutil;
use esm_util::chunkedbuffer::Buffer;

use super::block_header::IndexBlock;
use super::encoding::{InmemoryBlock, StorageBlock, hex_upper};
use super::filenames::{INDEX_FILENAME, ITEMS_FILENAME, LENS_FILENAME};
use super::part::{Part, PartData};

#[cfg(test)]
mod tests;

/// One of the streams of a part.
enum Input<'a> {
    Memory { buf: &'a Buffer, offset: u64 },
    File(Reader),
}

impl Input<'_> {
    /// Replaces the contents of `dst` with the next `n` bytes.
    fn must_read(&mut self, dst: &mut Vec<u8>, n: u32) {
        bytesutil::resize_no_copy_may_overallocate(dst, n as usize);
        match self {
            Self::Memory { buf, offset } => {
                buf.must_read_at(dst, *offset);
                *offset += u64::from(n);
            }
            Self::File(r) => fs::must_read_data(r, dst),
        }
    }
}

/// Where the blocks come from.
enum Source<'a> {
    /// A single raw block, which is already in [`BlockStreamReader::block`]. True until it is returned.
    Block(bool),
    Part(Box<PartReader<'a>>),
}

struct PartReader<'a> {
    part: &'a Part,
    index: Input<'a>,
    items: Input<'a>,
    lens: Input<'a>,

    /// The index of the next metaindex row.
    mr_idx: usize,
    idxb: IndexBlock,
    /// The index of the next block header in `idxb`.
    bh_idx: usize,

    sb: StorageBlock,
    packed: Vec<u8>,

    items_read: u64,
    blocks_read: u64,
}

pub(super) struct BlockStreamReader<'a> {
    /// The current block after [`Self::next_block`] returned true.
    pub(super) block: InmemoryBlock,
    /// The index of the current item in `block`.
    pub(super) curr_item_idx: usize,
    source: Source<'a>,
}

impl fmt::Display for BlockStreamReader<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.source {
            Source::Block(_) => write!(f, "inmemoryBlock with {} items", self.block.items.len()),
            Source::Part(pr) if pr.part.inmemory().is_some() => write!(f, "{}", pr.part.ph),
            Source::Part(pr) => write!(f, "{}", pr.part.path.display()),
        }
    }
}

impl<'a> BlockStreamReader<'a> {
    /// Reads the items of a raw block.
    pub(super) fn from_block(mut ib: InmemoryBlock) -> Self {
        ib.sort_items();
        Self { block: ib, curr_item_idx: 0, source: Source::Block(true) }
    }

    /// Reads all the blocks of `part`.
    ///
    /// Files are read without polluting the OS page cache, since the part is usually deleted after the merge.
    pub(super) fn from_part(part: &'a Part) -> Self {
        let [index, items, lens] = match &part.data {
            PartData::Memory(mp) => {
                [&mp.index_data, &mp.items_data, &mp.lens_data].map(|buf| Input::Memory { buf, offset: 0 })
            }
            PartData::File(_) => {
                let mut files = [const { None }; 3];
                let mut pfo = ParallelFileOpener::new();
                for (file, name) in files.iter_mut().zip([INDEX_FILENAME, ITEMS_FILENAME, LENS_FILENAME]) {
                    pfo.add(part.path.join(name), file, true);
                }
                pfo.run();
                files.map(|f| {
                    let Some(f) = f else {
                        panicf!("BUG: ParallelFileOpener didn't open a file at {:?}", part.path);
                    };
                    Input::File(f)
                })
            }
        };
        let pr = PartReader {
            part,
            index,
            items,
            lens,
            mr_idx: 0,
            idxb: IndexBlock::default(),
            bh_idx: 0,
            sb: StorageBlock::default(),
            packed: Vec::new(),
            items_read: 0,
            blocks_read: 0,
        };
        Self { block: InmemoryBlock::default(), curr_item_idx: 0, source: Source::Part(Box::new(pr)) }
    }

    #[inline]
    pub(super) fn curr_item(&self) -> &[u8] {
        self.block.item(self.curr_item_idx)
    }

    /// Reads the next block. Returns false if there are no more blocks.
    ///
    /// It must not be called again after it returned false or an error.
    pub(super) fn next_block(&mut self) -> Result<bool> {
        self.curr_item_idx = 0;
        match &mut self.source {
            Source::Block(is_pending) => Ok(std::mem::take(is_pending)),
            Source::Part(pr) => pr.next_block(&mut self.block),
        }
    }

    /// The header of the current block and the index block which contains it.
    #[cfg(test)]
    pub(super) fn curr_header(&self) -> (&IndexBlock, &super::block_header::BlockHeader) {
        match &self.source {
            Source::Part(pr) => (&pr.idxb, &pr.idxb.bhs[pr.bh_idx - 1]),
            Source::Block(_) => panic!("raw blocks have no headers"),
        }
    }
}

impl PartReader<'_> {
    fn next_block(&mut self, block: &mut InmemoryBlock) -> Result<bool> {
        let ph = &self.part.ph;
        if self.bh_idx >= self.idxb.bhs.len()
            && !self.read_next_index_block().context("cannot read the next index block")?
        {
            if let Some(last) = block.items.last() {
                let last_item = last.bytes(&block.data);
                if ph.last_item != last_item {
                    bail!("unexpected last item; got {}; want {}", hex_upper(last_item), hex_upper(&ph.last_item));
                }
            }
            return Ok(false);
        }
        let bh = &self.idxb.bhs[self.bh_idx];
        self.bh_idx += 1;

        self.items.must_read(&mut self.sb.items_data, bh.items_block_size);
        self.lens.must_read(&mut self.sb.lens_data, bh.lens_block_size);
        let (first_item, common_prefix) = (self.idxb.first_item(bh), self.idxb.common_prefix(bh));
        block.unmarshal_data(&self.sb, first_item, common_prefix, bh.items_count, bh.marshal_type).with_context(
            || {
                format!(
                    "cannot unmarshal inmemoryBlock from storageBlock with firstItem={}, commonPrefix={}, itemsCount={}, marshalType={}",
                    hex_upper(first_item),
                    hex_upper(common_prefix),
                    bh.items_count,
                    bh.marshal_type as u8
                )
            },
        )?;

        if self.blocks_read == 0 && ph.first_item != block.item(0) {
            bail!("unexpected first item; got {}; want {}", hex_upper(block.item(0)), hex_upper(&ph.first_item));
        }
        self.blocks_read += 1;
        if self.blocks_read > ph.blocks_count {
            bail!(
                "too many blocks read: {}; must be smaller than partHeader.blocksCount {}",
                self.blocks_read,
                ph.blocks_count
            );
        }
        self.items_read += block.items.len() as u64;
        if self.items_read > ph.items_count {
            bail!(
                "too many items read: {}; must be smaller than partHeader.itemsCount {}",
                self.items_read,
                ph.items_count
            );
        }
        Ok(true)
    }

    /// Returns false if there are no more index blocks.
    fn read_next_index_block(&mut self) -> Result<bool> {
        let Some(mr) = self.part.metaindex.rows.get(self.mr_idx) else {
            return Ok(false);
        };
        self.mr_idx += 1;
        self.bh_idx = 0;
        self.index.must_read(&mut self.packed, mr.index_block_size);
        self.idxb
            .unmarshal(&self.packed, mr.block_headers_count)
            .with_context(|| format!("cannot unmarshal blockHeaders in the index block #{}", self.mr_idx))?;
        Ok(true)
    }
}
