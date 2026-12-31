//! Sequential reading of all the blocks in a part.
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, ensure};
use esm_encoding::encoding;
use esm_fs::filestream::{ParallelFileOpener, Reader};
use esm_fs::fs;
use esm_runtime::panicf;
use esm_util::bytesutil::resize_no_copy_may_overallocate;
use esm_util::pool::Pool;

use super::block::Block;
use super::block_header::{BlockHeader, MARSHALED_BLOCK_HEADER_SIZE};
use super::filenames::{INDEX_FILENAME, METAINDEX_FILENAME, TIMESTAMPS_FILENAME, VALUES_FILENAME};
use super::inmemory_part::InmemoryPart;
use super::metaindex_row::{MetaindexRow, unmarshal_metaindex_rows};
use super::part_header::PartHeader;
use super::tsid::Tsid;

struct Files {
    timestamps: Reader,
    values: Reader,
    index: Reader,
}

enum Source {
    Memory(Arc<InmemoryPart>),
    Files { path: PathBuf, files: Box<Files> },
}

macro_rules! source_readers {
    ($($name:ident => $file:ident, $buffer:ident;)*) => { $(
        /// Reads the next bytes, which are located at the given offset.
        fn $name(&mut self, dst: &mut [u8], offset: u64) {
            match self {
                Self::Memory(mp) => mp.$buffer.must_read_at(dst, offset),
                Self::Files { files, .. } => fs::must_read_data(&mut files.$file, dst),
            }
        }
    )* };
}

impl Source {
    source_readers! {
        read_timestamps => timestamps, timestamps_data;
        read_values => values, values_data;
        read_index => index, index_data;
    }
}

/// Reusable memory of the reader.
#[derive(Default)]
struct Buffers {
    block: Block,
    prev_timestamps_data: Vec<u8>,
    index_data: Vec<u8>,
    compressed_index_data: Vec<u8>,
}

static BUFFERS: Pool<Buffers> = Pool::new(32);

/// Reads blocks of a part one by one. Dropping it closes the files.
pub struct BlockStreamReader {
    /// The current block.
    ///
    /// The contents may be moved out, since it is overwritten by the next [`Self::next_block`] call.
    pub(super) block: Block,
    source: Source,
    ph: PartHeader,
    mrs: std::vec::IntoIter<MetaindexRow>,
    /// The metaindex row for the current index block.
    mr: MetaindexRow,
    /// The id of the last read block, for checking that ids increase over time.
    prev_tsid: Tsid,
    /// The total number of rows read so far.
    rows_count: u64,
    /// The total number of blocks read so far.
    blocks_count: u64,
    /// The number of block headers read from the current index block.
    index_block_headers_count: u32,
    timestamps_block_offset: u64,
    values_block_offset: u64,
    index_block_offset: u64,
    prev_timestamps_block_offset: u64,
    prev_timestamps_data: Vec<u8>,
    index_data: Vec<u8>,
    /// The offset of the next block header in `index_data`.
    index_cursor: usize,
    compressed_index_data: Vec<u8>,
}

impl std::fmt::Display for BlockStreamReader {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.source {
            Source::Memory(_) => self.ph.fmt(f),
            Source::Files { path, .. } => path.display().fmt(f),
        }
    }
}

impl BlockStreamReader {
    fn new(source: Source, ph: PartHeader, mrs: Vec<MetaindexRow>) -> Self {
        let mut b = BUFFERS.get_or(Buffers::default);
        b.block.reset();
        b.prev_timestamps_data.clear();
        b.index_data.clear();
        Self {
            block: b.block,
            source,
            ph,
            mrs: mrs.into_iter(),
            mr: MetaindexRow::default(),
            prev_tsid: Tsid::default(),
            rows_count: 0,
            blocks_count: 0,
            index_block_headers_count: 0,
            timestamps_block_offset: 0,
            values_block_offset: 0,
            index_block_offset: 0,
            prev_timestamps_block_offset: 0,
            prev_timestamps_data: b.prev_timestamps_data,
            index_data: b.index_data,
            index_cursor: 0,
            compressed_index_data: b.compressed_index_data,
        }
    }

    pub fn from_inmemory_part(mp: Arc<InmemoryPart>) -> Self {
        let mrs = unmarshal_metaindex_rows(&mp.read_metaindex())
            .unwrap_or_else(|e| panicf!("BUG: cannot unmarshal metaindex rows from inmemoryPart: {e:#}"));
        let ph = mp.ph.clone();
        Self::new(Source::Memory(mp), ph, mrs)
    }

    /// Opens a file-based part at `path`.
    ///
    /// Files in the part are always read without OS cache pollution, since they are usually deleted after the merge.
    pub fn from_file_part(path: &Path) -> Self {
        let ph = PartHeader::must_read_metadata(path);
        let mrs = must_read_metaindex_file(path);

        // Open part files in parallel in order to speed up this operation
        // on high-latency storage systems such as NFS or Ceph.
        let (mut timestamps, mut values, mut index) = (None, None, None);
        let mut pfo = ParallelFileOpener::new();
        pfo.add(path.join(TIMESTAMPS_FILENAME), &mut timestamps, true);
        pfo.add(path.join(VALUES_FILENAME), &mut values, true);
        pfo.add(path.join(INDEX_FILENAME), &mut index, true);
        pfo.run();
        let (Some(timestamps), Some(values), Some(index)) = (timestamps, values, index) else {
            panicf!("BUG: missing files for the part {path:?}");
        };
        let files = Box::new(Files { timestamps, values, index });
        Self::new(Source::Files { path: path.to_owned(), files }, ph, mrs)
    }

    /// Returns the header of the part.
    pub fn header(&self) -> &PartHeader {
        &self.ph
    }

    /// Returns the current block.
    pub fn block(&mut self) -> &mut Block {
        &mut self.block
    }

    /// Reads the next block into [`Self::block`]. Returns false if there are no more blocks.
    ///
    /// The reader mustn't be used after an error.
    pub fn next_block(&mut self) -> Result<bool> {
        self.read_block()
            .with_context(|| format!("error when reading part {:?}: cannot read next block", self.to_string()))
    }

    fn read_block(&mut self) -> Result<bool> {
        if self.index_cursor == self.index_data.len() {
            ensure!(
                self.index_block_headers_count == self.mr.block_headers_count,
                "invalid number of block headers in the previous index block at offset {}; got {}; want {}",
                self.prev_index_block_offset(),
                self.index_block_headers_count,
                self.mr.block_headers_count
            );
            self.index_block_headers_count = 0;
            if !self.read_index_block().context("cannot read index block")? {
                return Ok(false);
            }
        }

        let (bh, _) = BlockHeader::unmarshal(&self.index_data[self.index_cursor..]).with_context(|| {
            format!("cannot parse block header read from index data at offset {}", self.prev_index_block_offset())
        })?;
        self.index_cursor += MARSHALED_BLOCK_HEADER_SIZE;
        self.index_block_headers_count += 1;
        let share_timestamps = self.check_block_header(&bh)?;

        let b = &mut self.block;
        b.reset();
        b.bh = bh;

        if !share_timestamps {
            resize_no_copy_may_overallocate(&mut self.prev_timestamps_data, bh.timestamps_block_size as usize);
            self.source.read_timestamps(&mut self.prev_timestamps_data, self.timestamps_block_offset);
            self.prev_timestamps_block_offset = self.timestamps_block_offset;
            self.timestamps_block_offset += u64::from(bh.timestamps_block_size);
        }
        b.timestamps_data.extend_from_slice(&self.prev_timestamps_data);

        resize_no_copy_may_overallocate(&mut b.values_data, bh.values_block_size as usize);
        self.source.read_values(&mut b.values_data, self.values_block_offset);
        self.values_block_offset += u64::from(bh.values_block_size);
        Ok(true)
    }

    /// Validates `bh` against the data read so far.
    ///
    /// Returns true if the block has the same timestamps as the previous one.
    fn check_block_header(&mut self, bh: &BlockHeader) -> Result<bool> {
        ensure!(
            bh.tsid >= self.prev_tsid,
            "possible data corruption: the next TSID={:?} is smaller than the previous TSID={:?}",
            bh.tsid,
            self.prev_tsid
        );
        self.prev_tsid = bh.tsid;

        self.blocks_count += 1;
        ensure!(
            self.blocks_count <= self.ph.blocks_count,
            "too many blocks found in the block stream; got {}; cannot be bigger than {}",
            self.blocks_count,
            self.ph.blocks_count
        );
        self.rows_count += u64::from(bh.rows_count);
        ensure!(
            self.rows_count <= self.ph.rows_count,
            "too many rows found in the block stream; got {}; cannot be bigger than {}",
            self.rows_count,
            self.ph.rows_count
        );
        ensure!(
            bh.min_timestamp >= self.ph.min_timestamp,
            "invalid MinTimestamp at block header at offset {}; got {}; cannot be smaller than {}",
            self.prev_index_block_offset(),
            bh.min_timestamp,
            self.ph.min_timestamp
        );
        ensure!(
            bh.max_timestamp <= self.ph.max_timestamp,
            "invalid MaxTimestamp at block header at offset {}; got {}; cannot be bigger than {}",
            self.prev_index_block_offset(),
            bh.max_timestamp,
            self.ph.max_timestamp
        );
        let share_timestamps =
            !self.prev_timestamps_data.is_empty() && bh.timestamps_block_offset == self.prev_timestamps_block_offset;
        if share_timestamps {
            ensure!(
                bh.timestamps_block_size as usize == self.prev_timestamps_data.len(),
                "invalid TimestampsBlockSize at block header at offset {}; got {}; want {}",
                self.prev_index_block_offset(),
                bh.timestamps_block_size,
                self.prev_timestamps_data.len()
            );
        } else {
            ensure!(
                bh.timestamps_block_offset == self.timestamps_block_offset,
                "invalid TimestampsBlockOffset at block header at offset {}; got {}; want {}",
                self.prev_index_block_offset(),
                bh.timestamps_block_offset,
                self.timestamps_block_offset
            );
        }
        ensure!(
            bh.values_block_offset == self.values_block_offset,
            "invalid ValuesBlockOffset at block header at offset {}; got {}; want {}",
            self.prev_index_block_offset(),
            bh.values_block_offset,
            self.values_block_offset
        );
        Ok(share_timestamps)
    }

    /// Reads the next index block. Returns false if there are no more index blocks.
    fn read_index_block(&mut self) -> Result<bool> {
        let Some(mr) = self.mrs.next() else {
            return Ok(false);
        };
        self.mr = mr;
        let mr = &self.mr;
        ensure!(
            self.index_block_offset == mr.index_block_offset,
            "invalid IndexBlockOffset in metaindex row; got {}; want {}",
            mr.index_block_offset,
            self.index_block_offset
        );
        ensure!(
            mr.min_timestamp >= self.ph.min_timestamp,
            "invalid MinTimestamp in metaindex row; got {}; cannot be smaller than {}",
            mr.min_timestamp,
            self.ph.min_timestamp
        );
        ensure!(
            mr.max_timestamp <= self.ph.max_timestamp,
            "invalid MaxTimestamp in metaindex row; got {}; cannot be bigger than {}",
            mr.max_timestamp,
            self.ph.max_timestamp
        );

        resize_no_copy_may_overallocate(&mut self.compressed_index_data, mr.index_block_size as usize);
        self.source.read_index(&mut self.compressed_index_data, self.index_block_offset);
        self.index_data.clear();
        self.index_cursor = 0;
        encoding::decompress_zstd(&mut self.index_data, &self.compressed_index_data)
            .with_context(|| format!("cannot decompress index block at offset {}", self.index_block_offset))?;
        self.index_block_offset += u64::from(mr.index_block_size);
        Ok(true)
    }

    fn prev_index_block_offset(&self) -> u64 {
        self.index_block_offset - u64::from(self.mr.index_block_size)
    }
}

impl Drop for BlockStreamReader {
    fn drop(&mut self) {
        self.block.release_big_buffers();
        BUFFERS.put(Buffers {
            block: std::mem::take(&mut self.block),
            prev_timestamps_data: std::mem::take(&mut self.prev_timestamps_data),
            index_data: std::mem::take(&mut self.index_data),
            compressed_index_data: std::mem::take(&mut self.compressed_index_data),
        });
    }
}

/// Reads the metaindex of the file-based part at `path`.
pub(super) fn must_read_metaindex_file(path: &Path) -> Vec<MetaindexRow> {
    let metaindex_path = path.join(METAINDEX_FILENAME);
    let mut data = vec![0; fs::must_file_size(&metaindex_path) as usize];
    fs::must_read_data(&mut Reader::must_open(&metaindex_path, true), &mut data);
    unmarshal_metaindex_rows(&data)
        .unwrap_or_else(|e| panicf!("FATAL: cannot unmarshal metaindex rows from file part {metaindex_path:?}: {e:#}"))
}

#[cfg(test)]
pub(super) mod tests;
