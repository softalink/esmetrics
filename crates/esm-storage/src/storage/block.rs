//! A block of time series values, which is the unit of storage.
use anyhow::{Context, Result, anyhow, bail, ensure};
use esm_encoding::{decimal, encoding};
use esm_runtime::panicf;

use super::block_header::BlockHeader;
use super::dedup;
use super::time::TimeRange;
use super::tsid::Tsid;

/// The maximum number of rows per block.
pub const MAX_ROWS_PER_BLOCK: usize = 8 * 1024;

/// The maximum size of values in the block.
pub const MAX_BLOCK_SIZE: usize = 8 * MAX_ROWS_PER_BLOCK;

/// A block of time series values. It holds either marshaled or unmarshaled data.
#[derive(Clone, Debug, Default)]
pub struct Block {
    pub(super) bh: BlockHeader,
    /// The index of the next row to read; the preceding rows are dropped.
    pub(super) next_idx: usize,
    pub(super) timestamps: Vec<i64>,
    pub(super) values: Vec<i64>,
    /// Marshaled representation of the timestamps.
    pub(super) timestamps_data: Vec<u8>,
    /// Marshaled representation of the values.
    pub(super) values_data: Vec<u8>,
}

impl Block {
    /// Resets the block. The allocated memory is kept for reuse.
    pub fn reset(&mut self) {
        self.bh = BlockHeader::default();
        self.next_idx = 0;
        self.timestamps.clear();
        self.values.clear();
        self.timestamps_data.clear();
        self.values_data.clear();
    }

    /// Frees the buffers which are too big for keeping them in a pool.
    ///
    /// The buffers of small blocks are worth to be reused, since there are many small merges,
    /// while the cost of an allocation is negligible for merges with big blocks.
    pub(super) fn release_big_buffers(&mut self) {
        const MAX_POOLED_ROWS: usize = 1024;
        for v in [&mut self.timestamps, &mut self.values] {
            if v.capacity() > MAX_POOLED_ROWS {
                *v = Vec::new();
            }
        }
        for v in [&mut self.timestamps_data, &mut self.values_data] {
            if v.capacity() > 8 * MAX_POOLED_ROWS {
                *v = Vec::new();
            }
        }
    }

    /// Copies `src` to `self`, except of the rows which are already read from `src`.
    pub fn copy_from(&mut self, src: &Block) {
        self.reset();
        self.bh = src.bh;
        self.timestamps.extend_from_slice(&src.timestamps[src.next_idx..]);
        self.values.extend_from_slice(&src.values[src.next_idx..]);
        self.timestamps_data.extend_from_slice(&src.timestamps_data);
        self.values_data.extend_from_slice(&src.values_data);
    }

    /// Initializes the block with the given series id, timestamps, values and scale.
    pub fn init(&mut self, tsid: Tsid, timestamps: &[i64], values: &[i64], scale: i16, precision_bits: u8) {
        self.reset();
        self.bh.tsid = tsid;
        self.bh.scale = scale;
        self.bh.precision_bits = precision_bits;
        self.timestamps.extend_from_slice(timestamps);
        self.values.extend_from_slice(values);
        if !self.timestamps.is_empty() {
            self.fixup_timestamps();
        }
    }

    pub fn header(&self) -> &BlockHeader {
        &self.bh
    }

    /// Returns the number of rows according to the block header.
    pub fn rows_count(&self) -> usize {
        self.bh.rows_count as usize
    }

    /// Returns the remaining unmarshaled timestamps and decimal values. The scale is in the header.
    pub fn rows(&self) -> (&[i64], &[i64]) {
        (&self.timestamps[self.next_idx..], &self.values[self.next_idx..])
    }

    /// Advances to the next row and returns false if there are no more rows.
    pub fn next_row(&mut self) -> bool {
        if self.next_idx == self.values.len() {
            return false;
        }
        self.next_idx += 1;
        true
    }

    /// Sets the time range in the header from the remaining rows, which cannot be empty.
    pub(super) fn fixup_timestamps(&mut self) {
        self.bh.min_timestamp = self.timestamps[self.next_idx];
        self.bh.max_timestamp = self.timestamps[self.timestamps.len() - 1];
    }

    /// Returns true if the block holds marshaled data.
    #[inline]
    pub(super) fn is_marshaled(&self) -> bool {
        self.values.is_empty()
    }

    /// Returns the number of the remaining rows in marshaled or unmarshaled block.
    #[inline]
    pub(super) fn remaining_rows(&self) -> usize {
        if self.is_marshaled() { self.bh.rows_count as usize } else { self.values.len() - self.next_idx }
    }

    /// Returns true if the block shouldn't be merged with the blocks following it.
    pub(super) fn too_big(&self) -> bool {
        self.remaining_rows() >= MAX_ROWS_PER_BLOCK || self.values_data.len() >= MAX_BLOCK_SIZE
    }

    pub(super) fn assert_unmarshaled(&self) {
        if !self.values_data.is_empty() || !self.timestamps_data.is_empty() {
            panicf!(
                "BUG: valuesData and timestampsData must be empty; got {} and {} bytes",
                self.values_data.len(),
                self.timestamps_data.len()
            );
        }
        if self.values.len() != self.timestamps.len() {
            panicf!(
                "BUG: the number of values must match the number of timestamps; got {} vs {}",
                self.values.len(),
                self.timestamps.len()
            );
        }
        if self.next_idx > self.values.len() {
            panicf!("BUG: nextIdx cannot exceed the number of values; got {} vs {}", self.next_idx, self.values.len());
        }
    }

    pub(super) fn assert_mergeable(&self, b: &Block) {
        if self.bh.tsid.metric_id != b.bh.tsid.metric_id {
            panicf!("BUG: unequal TSID: {:?} vs {:?}", self.bh.tsid, b.bh.tsid);
        }
        if self.bh.scale != b.bh.scale {
            panicf!("BUG: unequal Scale: {} vs {}", self.bh.scale, b.bh.scale);
        }
    }

    /// De-duplicates the samples, unmarshaling the block if needed. Does nothing if de-duplication is disabled.
    pub(super) fn deduplicate_samples_during_merge(&mut self) {
        if !dedup::is_dedup_enabled() {
            return;
        }
        // Unmarshal the block before de-duplication.
        if let Err(e) = self.unmarshal_data() {
            panicf!("FATAL: cannot unmarshal block: {e:#}");
        }
        let start = self.next_idx;
        let n = dedup::deduplicate_during_merge(&mut self.timestamps[start..], &mut self.values[start..]);
        self.timestamps.truncate(start + n);
        self.values.truncate(start + n);
    }

    /// Marshals the remaining rows, unless the block is already marshaled.
    ///
    /// `timestamps_block_offset` and `values_block_offset` are stored in the header.
    pub fn marshal_data(&mut self, timestamps_block_offset: u64, values_block_offset: u64) {
        if self.is_marshaled() {
            // The data has been already marshaled.
            self.assert_marshaled();
        } else {
            self.assert_unmarshaled();
            let (timestamps, values) = (&self.timestamps[self.next_idx..], &self.values[self.next_idx..]);
            let Some(&max_timestamp) = timestamps.last() else {
                panicf!("BUG: values cannot be empty; nextIdx={}", self.next_idx);
            };
            let bh = &mut self.bh;
            (bh.values_marshal_type, bh.first_value) =
                encoding::marshal_values(&mut self.values_data, values, bh.precision_bits);
            (bh.timestamps_marshal_type, bh.min_timestamp) =
                encoding::marshal_timestamps(&mut self.timestamps_data, timestamps, bh.precision_bits);
            bh.max_timestamp = max_timestamp;
            bh.values_block_size = self.values_data.len() as u32;
            bh.timestamps_block_size = self.timestamps_data.len() as u32;
            bh.rows_count = values.len() as u32;
            self.timestamps.clear();
            self.values.clear();
            self.next_idx = 0;
        }
        self.bh.timestamps_block_offset = timestamps_block_offset;
        self.bh.values_block_offset = values_block_offset;
    }

    pub(super) fn assert_marshaled(&self) {
        if self.next_idx != 0 {
            panicf!("BUG: nextIdx must be zero; got {}", self.next_idx);
        }
        if self.bh.timestamps_block_size as usize != self.timestamps_data.len() {
            panicf!(
                "BUG: invalid TimestampsBlockSize; got {}; expecting {}",
                self.bh.timestamps_block_size,
                self.timestamps_data.len()
            );
        }
        if self.bh.values_block_size as usize != self.values_data.len() {
            panicf!(
                "BUG: invalid ValuesBlockSize; got {}; expecting {}",
                self.bh.values_block_size,
                self.values_data.len()
            );
        }
        if self.bh.rows_count == 0 {
            panicf!("BUG: RowsCount must be greater than 0; got {}", self.bh.rows_count);
        }
    }

    /// Unmarshals the data into the block, unless it is already unmarshaled.
    pub fn unmarshal_data(&mut self) -> Result<()> {
        if !self.is_marshaled() {
            self.assert_unmarshaled();
            return Ok(());
        }
        self.timestamps.clear();
        unmarshal_rows(&self.bh, &self.timestamps_data, &self.values_data, &mut self.timestamps, &mut self.values)?;
        self.timestamps_data.clear();
        self.values_data.clear();
        self.next_idx = 0;
        Ok(())
    }

    /// Appends the rows of a marshaled block `b` to unmarshaled rows of `self` without touching `b`.
    pub(super) fn append_marshaled(&mut self, b: &Block) -> Result<()> {
        unmarshal_rows(&b.bh, &b.timestamps_data, &b.values_data, &mut self.timestamps, &mut self.values)
    }

    /// Appends the rows of the unmarshaled block within the time range `tr` to `dst_timestamps` and `dst_values`.
    pub fn append_rows_with_time_range_filter(
        &self,
        dst_timestamps: &mut Vec<i64>,
        dst_values: &mut Vec<f64>,
        tr: TimeRange,
    ) {
        let start = self.timestamps.iter().take_while(|&&ts| ts < tr.min_timestamp).count();
        let skip = self.timestamps[start..].iter().rev().take_while(|&&ts| ts > tr.max_timestamp).count();
        let end = self.timestamps.len() - skip;
        dst_timestamps.extend_from_slice(&self.timestamps[start..end]);
        decimal::append_decimal_to_float(dst_values, &self.values[start..end], self.bh.scale);
    }

    /// Appends the marshaled block to `dst`. [`Self::marshal_data`] must be called before.
    pub fn marshal(&self, dst: &mut Vec<u8>) {
        self.bh.marshal(dst);
        encoding::marshal_bytes(dst, &self.timestamps_data);
        encoding::marshal_bytes(dst, &self.values_data);
    }

    /// Replaces `self` with the block marshaled via [`Self::marshal`] and returns the rest of `src`.
    ///
    /// [`Self::unmarshal_data`] isn't called on the block.
    pub fn unmarshal<'a>(&mut self, src: &'a [u8]) -> Result<&'a [u8]> {
        self.reset();
        let (bh, src) = BlockHeader::unmarshal(src).context("cannot unmarshal blockHeader")?;
        self.bh = bh;
        let (timestamps_data, n) =
            encoding::unmarshal_bytes(src).ok_or_else(|| anyhow!("cannot unmarshal timestampsData"))?;
        let src = &src[n..];
        let (values_data, n) = encoding::unmarshal_bytes(src).ok_or_else(|| anyhow!("cannot unmarshal valuesData"))?;
        self.timestamps_data.extend_from_slice(timestamps_data);
        self.values_data.extend_from_slice(values_data);
        Ok(&src[n..])
    }

    /// Appends the block marshaled to a portable format to `dst`, so it could be read by other systems.
    pub fn marshal_portable(&mut self, dst: &mut Vec<u8>) {
        self.marshal_data(0, 0);
        self.bh.marshal_portable(dst);
        encoding::marshal_bytes(dst, &self.timestamps_data);
        encoding::marshal_bytes(dst, &self.values_data);
    }

    /// Unmarshals the block from the portable format and returns the rest of `src`.
    ///
    /// It is assumed that the block has been marshaled with [`Self::marshal_portable`].
    pub fn unmarshal_portable<'a>(&mut self, src: &'a [u8]) -> Result<&'a [u8]> {
        self.reset();
        let (bh, src) = BlockHeader::unmarshal_portable(src)?;
        self.bh = bh;
        let (timestamps_data, n) =
            encoding::unmarshal_bytes(src).ok_or_else(|| anyhow!("cannot read timestampsData"))?;
        let src = &src[n..];
        let (values_data, n) = encoding::unmarshal_bytes(src).ok_or_else(|| anyhow!("cannot read valuesData"))?;
        self.timestamps_data.extend_from_slice(timestamps_data);
        self.values_data.extend_from_slice(values_data);
        // Validate the header before unmarshaling, since the data may come from untrusted sources.
        self.bh.validate().context("invalid blockHeader")?;
        self.unmarshal_data().context("invalid data")?;
        Ok(&src[n..])
    }
}

/// Appends the rows of the marshaled block with the header `bh` to `timestamps` and `values`.
///
/// `timestamps` and `values` keep the original contents on error.
fn unmarshal_rows(
    bh: &BlockHeader,
    timestamps_data: &[u8],
    values_data: &[u8],
    timestamps: &mut Vec<i64>,
    values: &mut Vec<i64>,
) -> Result<()> {
    ensure!(bh.rows_count > 0, "RowsCount must be greater than 0; got {}", bh.rows_count);
    let rows_count = bh.rows_count as usize;
    let start = timestamps.len();
    let mut unmarshal = || {
        let mt = bh.timestamps_marshal_type;
        encoding::unmarshal_timestamps(timestamps, timestamps_data, mt, bh.min_timestamp, rows_count)?;
        let new_timestamps = &mut timestamps[start..];
        if bh.precision_bits < 64 {
            // Recover timestamps order after lossy compression.
            encoding::ensure_non_decreasing_sequence(new_timestamps, bh.min_timestamp, bh.max_timestamp);
        } else if mt.needs_validation() {
            // Ensure that timestamps are in the range [min_timestamp...max_timestamp] and are ordered.
            check_timestamps_bounds(new_timestamps, bh.min_timestamp, bh.max_timestamp)?;
        }
        encoding::unmarshal_values(values, values_data, bh.values_marshal_type, bh.first_value, rows_count)
    };
    let result = unmarshal();
    if result.is_err() {
        timestamps.truncate(start);
    }
    result
}

fn check_timestamps_bounds(timestamps: &[i64], min_timestamp: i64, max_timestamp: i64) -> Result<()> {
    let (Some(&first), Some(&last)) = (timestamps.first(), timestamps.last()) else {
        return Ok(());
    };
    let total = timestamps.len();
    if first < min_timestamp {
        bail!("timestamp for the row 0 out of {total} rows cannot be smaller than {min_timestamp}; got {first}");
    }
    if let Some(i) = timestamps.windows(2).position(|w| w[1] < w[0]) {
        bail!(
            "timestamp for the row {} cannot be smaller than the timestamp for the row {i} (total {total} rows); got {} vs {}",
            i + 1,
            timestamps[i + 1],
            timestamps[i]
        );
    }
    if last > max_timestamp {
        bail!("timestamp for the row {} (the last one) cannot be bigger than {max_timestamp}; got {last}", total - 1);
    }
    Ok(())
}

#[cfg(test)]
mod tests;
