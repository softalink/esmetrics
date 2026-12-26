//! Conversion of raw rows to in-memory parts.
use vm_encoding::decimal;
use vm_runtime::panicf;
use vm_util::pool::Pool;

use super::{PRECISION_BITS_WIDTH, RawRows};
use crate::storage::block::MAX_ROWS_PER_BLOCK;
use crate::storage::block_header::BlockHeader;
use crate::storage::block_stream_writer::BlockStreamWriter;
use crate::storage::dedup;
use crate::storage::inmemory_part::InmemoryPart;
use crate::storage::part_header::PartHeader;

/// The minimum compression level is used for first-level in-memory blocks, since they are going to be
/// re-compressed during subsequent merges. See <https://github.com/facebook/zstd/releases/tag/v1.3.4>
const COMPRESS_LEVEL: i32 = -5;

/// Reusable memory for the conversion.
#[derive(Default)]
struct Scratch {
    /// Offsets in `rows` by series slot.
    offsets: Vec<u32>,
    /// Row numbers grouped by series.
    rows: Vec<u32>,
    timestamps: Vec<i64>,
    float_values: Vec<f64>,
    values: Vec<i64>,
}

static POOL: Pool<Scratch> = Pool::new(16);

pub(super) fn release_pool() {
    while POOL.get().is_some() {}
}

impl RawRows {
    /// Writes the rows to the empty `mp` and returns the header for it.
    pub(in crate::storage) fn marshal_to_inmemory_part(&mut self, mp: &mut InmemoryPart) -> PartHeader {
        if self.is_empty() {
            panicf!("BUG: a part cannot be created from 0 rawRows");
        }
        if self.len() > u32::MAX as usize {
            panicf!("BUG: rows count must be smaller than 2^32; got {}", self.len());
        }
        let mut scratch = POOL.get_or(Scratch::default);
        let mut bsw = BlockStreamWriter::from_inmemory_part(mp, COMPRESS_LEVEL);

        // Group row numbers by series with counting sort. This is much cheaper than sorting the rows,
        // and only the ids of distinct series have to be ordered.
        let offsets = &mut scratch.offsets;
        offsets.clear();
        offsets.resize(self.series.len(), 0);
        for key in &self.keys {
            offsets[(key >> PRECISION_BITS_WIDTH) as usize] += 1;
        }
        let sorted_slots = self.series.sorted_slots();
        let mut offset = 0;
        for &slot in sorted_slots {
            let count = std::mem::replace(&mut offsets[slot as usize], offset);
            offset += count;
        }
        let mut rows = std::mem::take(&mut scratch.rows);
        rows.clear();
        rows.resize(self.keys.len(), 0);
        for (i, key) in self.keys.iter().enumerate() {
            let offset = &mut offsets[(key >> PRECISION_BITS_WIDTH) as usize];
            rows[*offset as usize] = i as u32;
            *offset += 1;
        }

        // Now offsets point to the end of the rows for every series.
        let mut used = 0;
        let mut start = 0;
        for i in 0..self.series.len() {
            let slot = self.series.sorted_slots()[i];
            let end = scratch.offsets[slot as usize] as usize;
            if start < end {
                self.marshal_series(&mut bsw, slot, &mut rows[start..end], &mut scratch);
                used += 1;
            }
            start = end;
        }
        self.series.used = used;
        scratch.rows = rows;
        POOL.put(scratch);
        bsw.must_close()
    }

    fn marshal_series(&self, bsw: &mut BlockStreamWriter<'_>, slot: u32, rows: &mut [u32], scratch: &mut Scratch) {
        let timestamp = |&i: &u32| self.timestamps[i as usize];
        if !rows.is_sorted_by_key(timestamp) {
            rows.sort_by_key(timestamp);
        }
        for rows in rows.chunks(MAX_ROWS_PER_BLOCK) {
            let Scratch { timestamps, float_values, values, .. } = &mut *scratch;
            timestamps.clear();
            timestamps.extend(rows.iter().map(timestamp));
            float_values.clear();
            float_values.extend(rows.iter().map(|&i| self.values[i as usize]));
            values.clear();
            let scale = decimal::append_float_to_decimal(values, float_values);
            if dedup::is_dedup_enabled() {
                let n = dedup::deduplicate_during_merge(timestamps, values);
                timestamps.truncate(n);
                values.truncate(n);
            }
            let precision_mask = (1 << PRECISION_BITS_WIDTH) - 1;
            let bh = BlockHeader {
                tsid: *self.series.get(slot),
                scale,
                precision_bits: (self.keys[rows[0] as usize] & precision_mask) as u8 + 1,
                ..BlockHeader::default()
            };
            bsw.write_rows(&bh, timestamps, values);
        }
    }
}
