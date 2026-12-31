//! Conversion of raw rows to in-memory parts.
use esm_encoding::decimal;
use esm_runtime::panicf;
use esm_util::pool::Pool;
use esm_util::uint64set;

use super::{PRECISION_BITS_MASK, PRECISION_BITS_WIDTH, RawRows};
use crate::storage::block::MAX_ROWS_PER_BLOCK;
use crate::storage::block_header::BlockHeader;
use crate::storage::block_stream_writer::BlockStreamWriter;
use crate::storage::dedup;
use crate::storage::inmemory_part::InmemoryPart;
use crate::storage::part_header::PartHeader;
use crate::storage::partition::get_compress_level;
use crate::storage::recent::Recent;
use crate::storage::tsid::Tsid;

/// The minimum compression level is used for first-level in-memory blocks, since they are going to be
/// re-compressed during subsequent merges. See <https://github.com/facebook/zstd/releases/tag/v1.3.4>
const COMPRESS_LEVEL: i32 = -5;

/// Selects the rows to drop during the conversion.
pub struct RowsFilter<'a> {
    pub deleted_metric_ids: &'a uint64set::Set,
    pub retention_deadline: i64,
    /// The number of dropped rows. It is updated by the conversion. De-duplicated rows aren't counted.
    pub rows_deleted: u64,
}

/// Reusable memory for the conversion.
#[derive(Default)]
struct Scratch {
    /// Offsets in `rows` by series slot.
    offsets: Vec<u32>,
    /// References to rows grouped by series: the index of the buffer in the higher bits and the row number in it.
    rows: Vec<u32>,
    /// The rows of the current series.
    timestamps: Vec<i64>,
    float_values: Vec<f64>,
    values: Vec<i64>,
    orders: Recent<TimeOrder>,
    /// `float_values` in the order of timestamps.
    sorted_values: Vec<f64>,
}

/// The order of rows with unordered timestamps.
///
/// Rows added by concurrent threads are interleaved in the same way for all the series, which are collected together.
#[derive(Default)]
struct TimeOrder {
    /// Timestamps in the original order.
    unsorted: Vec<i64>,
    sorted: Vec<i64>,
    /// Positions of the sorted timestamps in the original list.
    positions: Vec<u32>,
}

impl TimeOrder {
    fn init(&mut self, timestamps: &[i64]) {
        self.unsorted.clear();
        self.unsorted.extend_from_slice(timestamps);
        self.positions.clear();
        self.positions.extend(0..timestamps.len() as u32);
        // The sort must be stable, since the order of rows with identical timestamps matters for de-duplication.
        self.positions.sort_by_key(|&i| timestamps[i as usize]);
        self.sorted.clear();
        self.sorted.extend(self.positions.iter().map(|&i| timestamps[i as usize]));
    }
}

static POOL: Pool<Scratch> = Pool::new(8);

pub(super) fn release_pool() {
    while POOL.get().is_some() {}
}

impl Scratch {
    fn recycle(mut self) {
        // It becomes big only for series with a lot of rows, which is unusual.
        const MAX_POOLED_SAMPLES: usize = 64 * 1024;
        if self.timestamps.capacity() > MAX_POOLED_SAMPLES {
            self = Self { offsets: self.offsets, rows: self.rows, ..Self::default() };
        }
        POOL.put(self);
    }
}

/// Writes all the rows from `rowss` to the empty `mp`, and returns the header for it.
///
/// This gives the same part as converting every buffer to a separate part with the subsequent merge of these parts,
/// but every row is marshaled only once.
///
/// The contents of `rowss` are unspecified after the call. They may be only recycled.
pub(in crate::storage) fn marshal_to_inmemory_part(
    mp: &mut InmemoryPart,
    rowss: &mut [RawRows],
    mut filter: Option<&mut RowsFilter<'_>>,
) -> PartHeader {
    let rows_count: usize = rowss.iter().map(RawRows::len).sum();
    if rows_count == 0 {
        panicf!("BUG: a part cannot be created from 0 rawRows");
    }
    let max_len = rowss.iter().map(RawRows::len).max().unwrap_or(0);
    let row_bits = max_len.next_power_of_two().trailing_zeros();
    if (rowss.len() as u64) << row_bits > 1 << u32::BITS {
        panicf!("BUG: rows count must be smaller than 2^32; got {rows_count} rows in {} buffers", rowss.len());
    }

    let source_blocks_count = combine_series(rowss);
    let compress_level = if rowss.len() == 1 {
        COMPRESS_LEVEL
    } else {
        get_compress_level(rows_count as f64 / source_blocks_count as f64)
    };
    let mut scratch = POOL.get_or(Scratch::default);
    let mut bsw = BlockStreamWriter::from_inmemory_part(mp, compress_level);
    let sorted_slots = rowss[0].series.take_sorted_slots();
    let used = group_rows(rowss, &sorted_slots, row_bits, rows_count, &mut scratch);

    // Now offsets point to the end of the rows for every series.
    let rows = std::mem::take(&mut scratch.rows);
    let row_mask = (1 << row_bits) - 1;
    let mut start = 0;
    for &slot in &sorted_slots {
        let end = scratch.offsets[slot as usize] as usize;
        let series_rows = &rows[start..end];
        start = end;
        let Some(&first) = series_rows.first() else { continue };
        let tsid = *rowss[0].series.get(slot);
        if let Some(f) = &mut filter
            && f.deleted_metric_ids.has(tsid.metric_id)
        {
            f.rows_deleted += series_rows.len() as u64;
            continue;
        }

        // Shifting by u64 allows a single buffer with 32-bit row numbers.
        let position = |row: u32| ((u64::from(row) >> row_bits) as usize, (row & row_mask) as usize);
        scratch.timestamps.clear();
        scratch.float_values.clear();
        scratch.timestamps.reserve(series_rows.len());
        scratch.float_values.reserve(series_rows.len());
        for &row in series_rows {
            let (i, j) = position(row);
            let (timestamp, value) = rowss[i].samples[j];
            scratch.timestamps.push(timestamp);
            scratch.float_values.push(value);
        }
        let (i, j) = position(first);
        let precision_bits = (rowss[i].keys[j] & PRECISION_BITS_MASK) as u8 + 1;
        let retention_deadline = filter.as_ref().map_or(i64::MIN, |f| f.retention_deadline);
        let outdated = scratch.write_series(&mut bsw, tsid, precision_bits, retention_deadline);
        if let Some(f) = &mut filter {
            f.rows_deleted += outdated as u64;
        }
    }

    rowss[0].series.put_sorted_slots(sorted_slots);
    rowss[0].series.used = used;
    scratch.rows = rows;
    scratch.recycle();
    bsw.must_close()
}

/// Replaces slots in all the buffers with the slots from the table in the first buffer.
///
/// Returns the total number of distinct series in every buffer.
fn combine_series(rowss: &mut [RawRows]) -> usize {
    const UNKNOWN: u32 = u32::MAX;
    let Some((dst, others)) = rowss.split_first_mut() else {
        return 0;
    };
    let mut source_blocks_count = 0;
    let mut slots = Vec::new();
    for src in others {
        slots.clear();
        slots.resize(src.series.len(), UNKNOWN);
        let mut used = 0;
        for key in &mut src.keys {
            let src_slot = *key >> PRECISION_BITS_WIDTH;
            let slot = &mut slots[src_slot as usize];
            if *slot == UNKNOWN {
                *slot = dst.series.get_or_insert(src.series.get(src_slot));
                used += 1;
            }
            *key = *slot << PRECISION_BITS_WIDTH | (*key & PRECISION_BITS_MASK);
        }
        src.series.used = used;
        source_blocks_count += used;
    }
    // The number of series in the first buffer is close to the average one.
    source_blocks_count + source_blocks_count / rowss.len().saturating_sub(1).max(1)
}

/// Fills `scratch.rows` with references to rows grouped by series, and `scratch.offsets` with the ends of the groups.
///
/// Returns the number of distinct series.
///
/// This is a counting sort. It is much cheaper than sorting the rows, since only the ids
/// of distinct series have to be ordered.
fn group_rows(
    rowss: &[RawRows],
    sorted_slots: &[u32],
    row_bits: u32,
    rows_count: usize,
    scratch: &mut Scratch,
) -> usize {
    let Scratch { offsets, rows, .. } = scratch;
    offsets.clear();
    offsets.resize(sorted_slots.len(), 0);
    for key in rowss.iter().flat_map(|rows| &rows.keys) {
        offsets[(key >> PRECISION_BITS_WIDTH) as usize] += 1;
    }
    let mut offset = 0;
    let mut used = 0;
    for &slot in sorted_slots {
        let count = std::mem::replace(&mut offsets[slot as usize], offset);
        offset += count;
        used += usize::from(count > 0);
    }
    rows.clear();
    rows.resize(rows_count, 0);
    for (i, buffer) in rowss.iter().enumerate() {
        let first_row = ((i as u64) << row_bits) as u32;
        for (row, key) in (first_row..).zip(&buffer.keys) {
            let offset = &mut offsets[(key >> PRECISION_BITS_WIDTH) as usize];
            rows[*offset as usize] = row;
            *offset += 1;
        }
    }
    used
}

impl Scratch {
    /// Writes `self.timestamps` and `self.float_values` as blocks of the given series.
    ///
    /// Returns the number of dropped outdated samples.
    fn write_series(
        &mut self,
        bsw: &mut BlockStreamWriter<'_>,
        tsid: Tsid,
        precision_bits: u8,
        retention_deadline: i64,
    ) -> usize {
        let Self { timestamps, float_values, values, orders, sorted_values, .. } = self;
        if !timestamps.is_sorted() {
            let order = orders.get_or_fill(timestamps, |o| o.unsorted == *timestamps, |o| o.init(timestamps));
            timestamps.copy_from_slice(&order.sorted);
            sorted_values.clear();
            sorted_values.extend(order.positions.iter().map(|&i| float_values[i as usize]));
            std::mem::swap(float_values, sorted_values);
        }
        let outdated = timestamps.iter().take_while(|&&timestamp| timestamp < retention_deadline).count();
        let blocks = timestamps[outdated..].chunks_mut(MAX_ROWS_PER_BLOCK);
        for (timestamps, float_values) in blocks.zip(float_values[outdated..].chunks(MAX_ROWS_PER_BLOCK)) {
            values.clear();
            let scale = decimal::append_float_to_decimal(values, float_values);
            let mut len = values.len();
            if dedup::is_dedup_enabled() {
                len = dedup::deduplicate_during_merge(timestamps, values);
            }
            let bh = BlockHeader { tsid, scale, precision_bits, ..BlockHeader::default() };
            bsw.write_rows(&bh, &timestamps[..len], &values[..len]);
        }
        outdated
    }
}
