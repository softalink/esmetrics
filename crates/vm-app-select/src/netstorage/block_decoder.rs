//! Decoding blocks right into the buffers of a series.
//!
//! The series of a scrape target or of a line of the Influx protocol have the same timestamps, and
//! the storage keeps a single copy of them for adjacent blocks. So a worker often meets a
//! timestamps block which it has just decoded.
use anyhow::{Result, anyhow, ensure};
use vm_encoding::{decimal, encoding};
use vm_storage::storage::block::Block;
use vm_storage::storage::block_header::{BlockHeader, MARSHALED_BLOCK_HEADER_SIZE};
use vm_storage::storage::block_ref::BlockRef;
use vm_storage::storage::time::TimeRange;

/// The number of the timestamps blocks to remember. More than one is needed, since the next series
/// repeats all the timestamps blocks of the previous one. More of them only take memory: they are
/// needed for series with blocks in many parts, and these blocks are small.
const REMEMBERED_TIMESTAMPS: usize = 2;

/// The identity of a timestamps block with everything its decoding depends on.
#[derive(Clone, Copy, PartialEq, Eq)]
struct TimestampsKey {
    part: usize,
    offset: u64,
    size: u32,
    rows_count: u32,
    marshal_type: encoding::MarshalType,
    precision_bits: u8,
    min_timestamp: i64,
    max_timestamp: i64,
}

impl TimestampsKey {
    fn new(part: usize, bh: &BlockHeader) -> Self {
        Self {
            part,
            offset: bh.timestamps_block_offset,
            size: bh.timestamps_block_size,
            rows_count: bh.rows_count,
            marshal_type: bh.timestamps_marshal_type,
            precision_bits: bh.precision_bits,
            min_timestamp: bh.min_timestamp,
            max_timestamp: bh.max_timestamp,
        }
    }
}

#[derive(Default)]
struct DecodedTimestamps {
    /// `None` if `timestamps` are invalid.
    key: Option<TimestampsKey>,
    timestamps: Vec<i64>,
}

/// The buffers for decoding blocks.
#[derive(Default)]
pub(super) struct BlockDecoder {
    block: Block,
    /// The marshaled block.
    data: Vec<u8>,
    decoded: [DecodedTimestamps; REMEMBERED_TIMESTAMPS],
    /// The item of `decoded` to replace.
    next: usize,
    values: Vec<i64>,
}

impl BlockDecoder {
    /// Forgets the timestamps. It must be called before switching to another search, since `part`
    /// arguments of [`Self::append_rows`] are valid only within a search.
    pub(super) fn forget_timestamps(&mut self) {
        self.decoded.iter_mut().for_each(|d| d.key = None);
    }

    /// Appends the samples of the block on the time range `tr`. `part` identifies the part of the block.
    pub(super) fn append_rows(
        &mut self,
        br: &BlockRef,
        part: usize,
        tr: TimeRange,
        timestamps: &mut Vec<i64>,
        values: &mut Vec<f64>,
    ) -> Result<()> {
        let bh = br.header();
        let rows_count = bh.rows_count as usize;
        ensure!(rows_count > 0, "RowsCount must be greater than 0; got {rows_count}");
        br.must_read_block(&mut self.block);
        self.data.clear();
        // The compressed data is much smaller than the samples, so copying it costs nothing.
        self.block.marshal(&mut self.data);
        let data = &self.data[MARSHALED_BLOCK_HEADER_SIZE..];
        let (timestamps_data, n) =
            encoding::unmarshal_bytes(data).ok_or_else(|| anyhow!("cannot unmarshal timestampsData"))?;
        let (values_data, _) =
            encoding::unmarshal_bytes(&data[n..]).ok_or_else(|| anyhow!("cannot unmarshal valuesData"))?;

        let key = TimestampsKey::new(part, bh);
        let i = match self.decoded.iter().position(|d| d.key == Some(key)) {
            Some(i) => i,
            None => {
                let i = self.next;
                self.next = (i + 1) % REMEMBERED_TIMESTAMPS;
                let d = &mut self.decoded[i];
                d.key = None;
                decode_timestamps(&mut d.timestamps, timestamps_data, bh)?;
                d.key = Some(key);
                i
            }
        };
        let block_timestamps = &self.decoded[i].timestamps;
        let start = block_timestamps.partition_point(|&ts| ts < tr.min_timestamp);
        let end = start + block_timestamps[start..].partition_point(|&ts| ts <= tr.max_timestamp);

        if self.values.len() < rows_count {
            self.values.resize(rows_count, 0);
        }
        let block_values = &mut self.values[..rows_count];
        encoding::unmarshal_values_to(block_values, values_data, bh.values_marshal_type, bh.first_value)?;
        timestamps.extend_from_slice(&block_timestamps[start..end]);
        decimal::append_decimal_to_float(values, &block_values[start..end], bh.scale);
        Ok(())
    }
}

/// Decodes sorted timestamps, checking them in the same way as `Block::unmarshal_data` does.
fn decode_timestamps(dst: &mut Vec<i64>, src: &[u8], bh: &BlockHeader) -> Result<()> {
    let mt = bh.timestamps_marshal_type;
    dst.clear();
    encoding::unmarshal_timestamps(dst, src, mt, bh.min_timestamp, bh.rows_count as usize)?;
    if bh.precision_bits < 64 {
        // Recover the order after lossy compression.
        encoding::ensure_non_decreasing_sequence(dst, bh.min_timestamp, bh.max_timestamp);
        return Ok(());
    }
    if mt.needs_validation() {
        ensure!(dst.is_sorted(), "timestamps aren't sorted");
        let (first, last) = (dst[0], dst[dst.len() - 1]);
        ensure!(
            first >= bh.min_timestamp && last <= bh.max_timestamp,
            "timestamps must be in the range [{}..{}]; got [{first}..{last}]",
            bh.min_timestamp,
            bh.max_timestamp
        );
    }
    Ok(())
}
