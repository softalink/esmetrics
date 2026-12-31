//! Sequential writing of blocks to a new part.
use std::path::Path;

use esm_encoding::encoding;
use esm_fs::filestream::{ParallelFileCreator, Writer};
use esm_fs::fs;
use esm_runtime::panicf;
use esm_util::chunkedbuffer::Buffer;

use super::block_header::BlockHeader;
use super::encoding::{InmemoryBlock, Item, StorageBlock};
use super::filenames::{INDEX_FILENAME, ITEMS_FILENAME, LENS_FILENAME, METAINDEX_FILENAME};
use super::inmemory_part::InmemoryPart;
use super::metaindex_row::MetaindexRow;
use super::part_header::PartHeader;

/// The maximum size of an index block with multiple block headers.
pub(super) const MAX_INDEX_BLOCK_SIZE: usize = 64 * 1024;

/// The destination for one of the streams of a part.
enum Output {
    Memory(Buffer),
    File(Writer),
}

impl Output {
    fn must_write(&mut self, data: &[u8]) {
        match self {
            Self::Memory(buf) => buf.must_write(data),
            Self::File(w) => fs::must_write_data(w, data),
        }
    }

    fn into_buffer(self) -> Buffer {
        match self {
            Self::Memory(buf) => buf,
            Self::File(_) => panicf!("BUG: a file part cannot be converted to an in-memory part"),
        }
    }
}

pub(super) struct BlockStreamWriter {
    compress_level: i32,

    metaindex: Output,
    index: Output,
    items: Output,
    lens: Output,

    sb: StorageBlock,
    /// The metaindex row for the current index block.
    mr: MetaindexRow,
    mr_first_item: Vec<u8>,

    unpacked_index_block: Vec<u8>,
    unpacked_metaindex: Vec<u8>,
    packed: Vec<u8>,

    items_block_offset: u64,
    lens_block_offset: u64,
    index_block_offset: u64,
}

impl BlockStreamWriter {
    fn new([metaindex, index, items, lens]: [Output; 4], compress_level: i32) -> Self {
        Self {
            compress_level,
            metaindex,
            index,
            items,
            lens,
            sb: StorageBlock::default(),
            mr: MetaindexRow::default(),
            mr_first_item: Vec::new(),
            unpacked_index_block: Vec::new(),
            unpacked_metaindex: Vec::new(),
            packed: Vec::new(),
            items_block_offset: 0,
            lens_block_offset: 0,
            index_block_offset: 0,
        }
    }

    /// Writes an in-memory part, to be obtained via [`Self::finish_inmemory`].
    pub(super) fn new_inmemory(compress_level: i32) -> Self {
        Self::new(std::array::from_fn(|_| Output::Memory(Buffer::default())), compress_level)
    }

    /// Writes a part to the given path, which must not exist.
    ///
    /// The files don't pollute the OS page cache if `nocache` is set.
    pub(super) fn must_create_file_part(path: &Path, nocache: bool, compress_level: i32) -> Self {
        fs::must_mkdir_fail_if_exist(path);
        let mut files = [const { None }; 4];
        let mut pfc = ParallelFileCreator::new();
        let names = [METAINDEX_FILENAME, INDEX_FILENAME, ITEMS_FILENAME, LENS_FILENAME];
        for (file, name) in files.iter_mut().zip(names) {
            // Always cache the metaindex, since it is read immediately after the merge.
            pfc.add(path.join(name), file, nocache && name != METAINDEX_FILENAME);
        }
        pfc.run();
        let outputs = files.map(|f| {
            Output::File(f.unwrap_or_else(|| panicf!("BUG: ParallelFileCreator didn't create a file at {path:?}")))
        });
        Self::new(outputs, compress_level)
    }

    /// Writes the sorted `ib`.
    pub(super) fn write_block(&mut self, ib: &mut InmemoryBlock) {
        let marshal_type = ib.marshal_sorted_data(&mut self.sb, self.compress_level);
        self.items.must_write(&self.sb.items_data);
        self.lens.must_write(&self.sb.lens_data);
        let bh = BlockHeader {
            common_prefix: Item::default(),
            first_item: Item::default(),
            marshal_type,
            items_count: ib.items.len() as u32,
            items_block_offset: self.items_block_offset,
            lens_block_offset: self.lens_block_offset,
            items_block_size: self.sb.items_data.len() as u32,
            lens_block_size: self.sb.lens_data.len() as u32,
        };
        self.items_block_offset += u64::from(bh.items_block_size);
        self.lens_block_offset += u64::from(bh.lens_block_size);

        let index_block_len = self.unpacked_index_block.len();
        bh.marshal(&mut self.unpacked_index_block, &ib.common_prefix, ib.item(0));
        if self.unpacked_index_block.len() > MAX_INDEX_BLOCK_SIZE {
            self.unpacked_index_block.truncate(index_block_len);
            self.flush_index_data();
            bh.marshal(&mut self.unpacked_index_block, &ib.common_prefix, ib.item(0));
        }
        if self.mr.block_headers_count == 0 {
            self.mr_first_item.clear();
            self.mr_first_item.extend_from_slice(ib.item(0));
        }
        self.mr.block_headers_count += 1;
    }

    fn flush_index_data(&mut self) {
        if self.unpacked_index_block.is_empty() {
            return;
        }
        self.packed.clear();
        encoding::compress_zstd_level(&mut self.packed, &self.unpacked_index_block, self.compress_level);
        self.unpacked_index_block.clear();
        self.index.must_write(&self.packed);

        self.mr.index_block_size = self.packed.len() as u32;
        self.mr.index_block_offset = self.index_block_offset;
        self.index_block_offset += u64::from(self.mr.index_block_size);
        self.mr.marshal(&mut self.unpacked_metaindex, &self.mr_first_item);
        self.mr = MetaindexRow::default();
    }

    fn finish(mut self) -> [Output; 4] {
        self.flush_index_data();
        self.packed.clear();
        encoding::compress_zstd_level(&mut self.packed, &self.unpacked_metaindex, self.compress_level);
        self.metaindex.must_write(&self.packed);
        [self.metaindex, self.index, self.items, self.lens]
    }

    /// Flushes and fsyncs the files of the part.
    pub(super) fn must_close(self) {
        // Do it in parallel, since fsync may be slow.
        fs::must_close_parallel(self.finish());
    }

    /// Returns the written in-memory part.
    pub(super) fn finish_inmemory(self, ph: PartHeader) -> InmemoryPart {
        let [metaindex_data, index_data, items_data, lens_data] = self.finish().map(Output::into_buffer);
        InmemoryPart { ph, metaindex_data, index_data, items_data, lens_data }
    }
}
