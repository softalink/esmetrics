//! Parts stored in memory.
use std::path::Path;

use esm_fs::filestream::ParallelStreamWriter;
use esm_fs::fs;
use esm_util::chunkedbuffer::Buffer;

use super::block_stream_writer::BlockStreamWriter;
use super::encoding::InmemoryBlock;
use super::filenames::{INDEX_FILENAME, ITEMS_FILENAME, LENS_FILENAME, METAINDEX_FILENAME};
use super::part_header::PartHeader;

/// A part in memory. The contents of the buffers is the same as in the files of file parts.
#[derive(Default)]
pub(super) struct InmemoryPart {
    pub(super) ph: PartHeader,
    pub(super) metaindex_data: Buffer,
    pub(super) index_data: Buffer,
    pub(super) items_data: Buffer,
    pub(super) lens_data: Buffer,
}

impl Drop for InmemoryPart {
    fn drop(&mut self) {
        // Return the chunks to the pool.
        for buf in [&mut self.metaindex_data, &mut self.index_data, &mut self.items_data, &mut self.lens_data] {
            buf.reset();
        }
    }
}

impl InmemoryPart {
    /// Creates a part from a non-empty block with unsorted items.
    pub(super) fn from_block(ib: &mut InmemoryBlock) -> Self {
        ib.sort_items();
        let (first_item, last_item) = ib.bounds();
        let ph = PartHeader {
            items_count: ib.items.len() as u64,
            blocks_count: 1,
            first_item: first_item.to_vec(),
            last_item: last_item.to_vec(),
        };
        // Use the minimum possible compression level, since the part will be merged into a file part soon.
        let mut bsw = BlockStreamWriter::new_inmemory(-5);
        bsw.write_block(ib);
        bsw.finish_inmemory(ph)
    }

    /// Stores the part to the given path on disk.
    pub(super) fn must_store_to_disk(&self, path: &Path) {
        fs::must_mkdir_fail_if_exist(path);
        let mut psw = ParallelStreamWriter::new();
        for (name, buf) in [
            (METAINDEX_FILENAME, &self.metaindex_data),
            (INDEX_FILENAME, &self.index_data),
            (ITEMS_FILENAME, &self.items_data),
            (LENS_FILENAME, &self.lens_data),
        ] {
            psw.add(path.join(name), move |w| buf.write_to(w).1);
        }
        psw.run();
        self.ph.must_write_metadata(path);
        fs::must_sync_path_and_parent_dir(path);
    }

    pub(super) fn size(&self) -> u64 {
        let size = self.metaindex_data.size_bytes()
            + self.index_data.size_bytes()
            + self.items_data.size_bytes()
            + self.lens_data.size_bytes();
        size as u64
    }
}
