//! Writing of blocks to a part.
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use vm_encoding::encoding::{self, MarshalType};
use vm_fs::filestream::{ParallelFileCreator, Writer};
use vm_fs::fs;
use vm_runtime::panicf;
use vm_util::pool::Pool;

use super::block::{Block, MAX_BLOCK_SIZE};
use super::block_header::{BlockHeader, MARSHALED_BLOCK_HEADER_SIZE};
use super::filenames::{INDEX_FILENAME, METAINDEX_FILENAME, TIMESTAMPS_FILENAME, VALUES_FILENAME};
use super::inmemory_part::InmemoryPart;
use super::metaindex_row::MetaindexRow;
use super::part_header::PartHeader;

/// The number of blocks, which share timestamps with the previous block.
pub static TIMESTAMPS_BLOCKS_MERGED: AtomicU64 = AtomicU64::new(0);
/// The number of bytes saved by sharing timestamps between blocks.
pub static TIMESTAMPS_BYTES_SAVED: AtomicU64 = AtomicU64::new(0);

/// Reusable memory of the writer.
#[derive(Default)]
struct Buffers {
    index_data: Vec<u8>,
    metaindex_data: Vec<u8>,
    compressed: Vec<u8>,
    timestamps_data: Vec<u8>,
    values_data: Vec<u8>,
    /// Marshaled timestamps of the previous block.
    ///
    /// They are used for reducing disk space usage when serially written blocks have identical timestamps.
    /// This is usually the case when adjacent blocks contain metrics scraped from the same target.
    prev_timestamps_data: Vec<u8>,
    /// The timestamps `prev_timestamps_data` was marshaled from; valid only if `prev_encoding` is set.
    prev_timestamps: Vec<i64>,
}

/// How the timestamps of the previous block were marshaled.
#[derive(Clone, Copy)]
struct TimestampsEncoding {
    precision_bits: u8,
    marshal_type: MarshalType,
    first_timestamp: i64,
}

static BUFFERS: Pool<Box<Buffers>> = Pool::new(16);

struct Files {
    timestamps: Writer,
    values: Writer,
    index: Writer,
    metaindex: Writer,
}

enum Output<'a> {
    Memory(&'a mut InmemoryPart),
    Files(Box<Files>),
}

macro_rules! output_writers {
    ($($name:ident => $file:ident, $buffer:ident;)*) => { $(
        fn $name(&mut self, data: &[u8]) {
            match self {
                Self::Memory(mp) => mp.$buffer.must_write(data),
                Self::Files(files) => fs::must_write_data(&mut files.$file, data),
            }
        }
    )* };
}

impl Output<'_> {
    output_writers! {
        write_timestamps => timestamps, timestamps_data;
        write_values => values, values_data;
        write_index => index, index_data;
        write_metaindex => metaindex, metaindex_data;
    }
}

/// Writes blocks sorted by (series id, timestamp) to a part.
///
/// [`Self::must_close`] must be called for finishing the part.
pub struct BlockStreamWriter<'a> {
    out: Output<'a>,
    compress_level: i32,
    ph: PartHeader,
    mr: MetaindexRow,
    timestamps_block_offset: u64,
    values_block_offset: u64,
    index_block_offset: u64,
    prev_timestamps_block_offset: u64,
    prev_encoding: Option<TimestampsEncoding>,
    timestamps_blocks_merged: u64,
    timestamps_bytes_saved: u64,
    buffers: Box<Buffers>,
}

impl<'a> BlockStreamWriter<'a> {
    fn new(out: Output<'a>, compress_level: i32) -> Self {
        let mut buffers = BUFFERS.get_or(Box::default);
        buffers.index_data.clear();
        buffers.metaindex_data.clear();
        buffers.prev_timestamps_data.clear();
        Self {
            out,
            compress_level,
            ph: PartHeader::default(),
            mr: MetaindexRow::default(),
            timestamps_block_offset: 0,
            values_block_offset: 0,
            index_block_offset: 0,
            prev_timestamps_block_offset: 0,
            prev_encoding: None,
            timestamps_blocks_merged: 0,
            timestamps_bytes_saved: 0,
            buffers,
        }
    }

    /// Creates a writer to `mp`, which must be empty.
    pub fn from_inmemory_part(mp: &'a mut InmemoryPart, compress_level: i32) -> Self {
        Self::new(Output::Memory(mp), compress_level)
    }

    /// Creates a writer to a file-based part at `path`, which mustn't exist.
    ///
    /// The writer doesn't pollute OS page cache if `nocache` is set.
    pub fn from_file_part(path: &Path, nocache: bool, compress_level: i32) -> Self {
        fs::must_mkdir_fail_if_exist(path);

        // Create the files in parallel in order to reduce the duration of the operation
        // on high-latency storage systems such as NFS and Ceph.
        let (mut timestamps, mut values, mut index, mut metaindex) = (None, None, None, None);
        let mut pfc = ParallelFileCreator::new();
        pfc.add(path.join(TIMESTAMPS_FILENAME), &mut timestamps, nocache);
        pfc.add(path.join(VALUES_FILENAME), &mut values, nocache);
        pfc.add(path.join(INDEX_FILENAME), &mut index, nocache);
        // Always cache metaindex file in OS page cache, since it is immediately read after the merge.
        pfc.add(path.join(METAINDEX_FILENAME), &mut metaindex, false);
        pfc.run();
        let (Some(timestamps), Some(values), Some(index), Some(metaindex)) = (timestamps, values, index, metaindex)
        else {
            panicf!("BUG: missing files for the part {path:?}");
        };
        Self::new(Output::Files(Box::new(Files { timestamps, values, index, metaindex })), compress_level)
    }

    /// Writes the remaining data, closes the files and returns the header of the written part.
    pub fn must_close(mut self) -> PartHeader {
        self.flush_index_data();

        let buffers = &mut *self.buffers;
        buffers.compressed.clear();
        encoding::compress_zstd_level(&mut buffers.compressed, &buffers.metaindex_data, self.compress_level);
        self.out.write_metaindex(&buffers.compressed);

        if let Output::Files(files) = self.out {
            // Close the files in parallel in order to reduce the time needed for closing them
            // on high-latency storage systems such as NFS or Ceph.
            let Files { timestamps, values, index, metaindex } = *files;
            fs::must_close_parallel([timestamps, values, index, metaindex]);
        }
        BUFFERS.put(self.buffers);
        TIMESTAMPS_BLOCKS_MERGED.fetch_add(self.timestamps_blocks_merged, Ordering::Relaxed);
        TIMESTAMPS_BYTES_SAVED.fetch_add(self.timestamps_bytes_saved, Ordering::Relaxed);
        self.ph
    }

    /// Writes `b` and returns the number of rows in it before de-duplication.
    ///
    /// A marshaled block is written as is, unless de-duplication is enabled.
    pub fn write_external_block(&mut self, b: &mut Block) -> u64 {
        let rows_count = b.remaining_rows() as u64;
        b.deduplicate_samples_during_merge();
        if b.is_marshaled() {
            b.assert_marshaled();
            self.prev_encoding = None;
            self.write_block(b.bh, Some(&b.timestamps_data), Some(&b.values_data));
        } else {
            b.assert_unmarshaled();
            let (timestamps, values) = b.rows();
            self.write_rows(&b.bh, timestamps, values);
        }
        rows_count
    }

    /// Marshals the given rows and writes them as a single block.
    ///
    /// The series id, scale and precision bits are taken from `bh`.
    pub(super) fn write_rows(&mut self, bh: &BlockHeader, timestamps: &[i64], values: &[i64]) {
        let Some(&max_timestamp) = timestamps.last() else {
            panicf!("BUG: values cannot be empty");
        };
        if values.len() != timestamps.len() {
            panicf!(
                "BUG: the number of values must match the number of timestamps; got {} vs {}",
                values.len(),
                timestamps.len()
            );
        }
        let precision_bits = bh.precision_bits;
        let buffers = &mut *self.buffers;

        buffers.values_data.clear();
        let (values_marshal_type, first_value) =
            encoding::marshal_values(&mut buffers.values_data, values, precision_bits);

        // Blocks with the same timestamps usually go one after another, so avoid marshaling them again.
        let prev = self
            .prev_encoding
            .filter(|prev| prev.precision_bits == precision_bits && buffers.prev_timestamps == timestamps);
        let is_new = prev.is_none();
        let te = prev.unwrap_or_else(|| {
            buffers.timestamps_data.clear();
            let (marshal_type, first_timestamp) =
                encoding::marshal_timestamps(&mut buffers.timestamps_data, timestamps, precision_bits);
            buffers.prev_timestamps.clear();
            buffers.prev_timestamps.extend_from_slice(timestamps);
            TimestampsEncoding { precision_bits, marshal_type, first_timestamp }
        });
        self.prev_encoding = Some(te);

        let bh = BlockHeader {
            tsid: bh.tsid,
            min_timestamp: te.first_timestamp,
            max_timestamp,
            first_value,
            rows_count: values.len() as u32,
            scale: bh.scale,
            timestamps_marshal_type: te.marshal_type,
            values_marshal_type,
            precision_bits,
            ..BlockHeader::default()
        };
        if is_new {
            let timestamps_data = std::mem::take(&mut self.buffers.timestamps_data);
            self.write_block(bh, Some(&timestamps_data), None);
            self.buffers.timestamps_data = timestamps_data;
        } else {
            self.write_block(bh, None, None);
        }
    }

    /// Writes the block with the header `bh`, filling sizes and offsets in it.
    ///
    /// Missing `timestamps_data` means the data of the previous block; missing `values_data` means
    /// the contents of the corresponding buffer.
    fn write_block(&mut self, mut bh: BlockHeader, timestamps_data: Option<&[u8]>, values_data: Option<&[u8]>) {
        let buffers = &mut *self.buffers;

        let new_timestamps_data = timestamps_data.filter(|data| buffers.prev_timestamps_data != *data);
        if let Some(data) = new_timestamps_data {
            buffers.prev_timestamps_data.clear();
            buffers.prev_timestamps_data.extend_from_slice(data);
        }
        let timestamps_len = buffers.prev_timestamps_data.len();
        if new_timestamps_data.is_some() || timestamps_len == 0 {
            // Empty blocks aren't shared, since readers expect the offset of the next block for them.
            self.out.write_timestamps(&buffers.prev_timestamps_data);
            self.prev_timestamps_block_offset = self.timestamps_block_offset;
            self.timestamps_block_offset += timestamps_len as u64;
        } else {
            // The block has the same timestamps as the previous one, so point to them. This saves disk space.
            self.timestamps_blocks_merged += 1;
            self.timestamps_bytes_saved += timestamps_len as u64;
        }
        bh.timestamps_block_offset = self.prev_timestamps_block_offset;
        bh.timestamps_block_size = timestamps_len as u32;

        let values_data = values_data.unwrap_or(&buffers.values_data);
        self.out.write_values(values_data);
        bh.values_block_offset = self.values_block_offset;
        bh.values_block_size = values_data.len() as u32;
        self.values_block_offset += values_data.len() as u64;

        if buffers.index_data.len() + MARSHALED_BLOCK_HEADER_SIZE > MAX_BLOCK_SIZE {
            self.flush_index_data();
        }
        bh.marshal(&mut self.buffers.index_data);
        self.mr.register_block_header(&bh);

        self.ph.blocks_count += 1;
        self.ph.rows_count += u64::from(bh.rows_count);
        self.ph.min_timestamp = self.ph.min_timestamp.min(bh.min_timestamp);
        self.ph.max_timestamp = self.ph.max_timestamp.max(bh.max_timestamp);
    }

    fn flush_index_data(&mut self) {
        let buffers = &mut *self.buffers;
        if buffers.index_data.is_empty() {
            return;
        }

        // Write compressed index block to index data.
        buffers.compressed.clear();
        encoding::compress_zstd_level(&mut buffers.compressed, &buffers.index_data, self.compress_level);
        self.out.write_index(&buffers.compressed);
        buffers.index_data.clear();

        // Write metaindex row to metaindex data. The size fits u32, since index_data is limited by MAX_BLOCK_SIZE.
        let index_block_size = buffers.compressed.len();
        self.mr.index_block_offset = self.index_block_offset;
        self.mr.index_block_size = index_block_size as u32;
        self.mr.marshal(&mut buffers.metaindex_data);
        self.mr.reset();
        self.index_block_offset += index_block_size as u64;
    }
}
