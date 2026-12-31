//! Recently ingested rows, which aren't converted to parts yet.
use esm_util::pool::Pool;

mod marshal;
mod series_table;
mod shards;

use super::tsid::Tsid;
pub use marshal::RowsFilter;
pub(super) use marshal::marshal_to_inmemory_part;
use series_table::SeriesTable;
pub(super) use shards::RawRowsShards;

/// A raw timeseries row.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RawRow {
    /// The time series id.
    pub tsid: Tsid,
    /// The unix timestamp in milliseconds.
    pub timestamp: i64,
    /// The value for the given timestamp.
    pub value: f64,
    /// The number of significant bits in the value to store in the range `1..=64`.
    ///
    /// 1 means max. 50% error, 2 - 25%, 3 - 12.5%, 64 means no error.
    pub precision_bits: u8,
}

/// The maximum number of rows in a shard. It is the same as in Go: 8MiB of 48-byte rows,
/// since it determines the size of first-level parts.
pub(super) const MAX_RAW_ROWS_PER_SHARD: usize = (8 << 20) / 48;

const PRECISION_BITS_WIDTH: u32 = 6;
const PRECISION_BITS_MASK: u32 = (1 << PRECISION_BITS_WIDTH) - 1;
const MAX_SERIES: usize = 1 << (32 - PRECISION_BITS_WIDTH);

/// The timestamp and the value of a row. They are always accessed together.
type Sample = (i64, f64);

/// Pending rows in a compact form: 20 bytes per row plus a table with the ids of the distinct series.
///
/// The table outlives the rows, since the next rows usually belong to the same series.
#[derive(Default)]
pub struct RawRows {
    /// The slot in `series` and `precision_bits - 1` in the lower bits.
    keys: Vec<u32>,
    samples: Vec<Sample>,
    series: SeriesTable,
}

static POOL: Pool<RawRows> = Pool::new(16);

impl RawRows {
    /// Returns an empty buffer for the maximum number of rows in a shard.
    pub fn with_max_capacity() -> Self {
        let mut rows = POOL.get_or(Self::default);
        rows.keys.reserve_exact(MAX_RAW_ROWS_PER_SHARD);
        rows.samples.reserve_exact(MAX_RAW_ROWS_PER_SHARD);
        rows
    }

    /// Returns the buffer to the pool.
    pub fn recycle(mut self) {
        self.keys.clear();
        self.samples.clear();
        self.series.drop_if_stale();
        POOL.put(self);
    }

    /// Frees the memory held by idle buffers.
    fn release_pool() {
        while POOL.get().is_some() {}
        marshal::release_pool();
    }

    pub fn len(&self) -> usize {
        self.keys.len()
    }

    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }

    fn has_buffer(&self) -> bool {
        self.keys.capacity() > 0
    }

    fn free_rows(&self) -> usize {
        MAX_RAW_ROWS_PER_SHARD.saturating_sub(self.len())
    }

    /// Appends `rows` to the buffer.
    pub fn extend(&mut self, rows: &[RawRow]) {
        for r in rows {
            let slot = self.series.get_or_insert(&r.tsid);
            self.keys.push(
                slot << PRECISION_BITS_WIDTH | (u32::from(r.precision_bits).wrapping_sub(1) & PRECISION_BITS_MASK),
            );
            self.samples.push((r.timestamp, r.value));
        }
    }

    /// Appends the rows of `src` starting at `start`, as many as fit [`MAX_RAW_ROWS_PER_SHARD`].
    ///
    /// Returns the index of the first remaining row.
    fn extend_from_raw_rows(&mut self, src: &RawRows, start: usize) -> usize {
        const UNKNOWN: u32 = u32::MAX;
        let end = src.len().min(start + self.free_rows());
        let mut slots = vec![UNKNOWN; src.series.len()];
        self.keys.extend(src.keys[start..end].iter().map(|&key| {
            let slot = &mut slots[(key >> PRECISION_BITS_WIDTH) as usize];
            if *slot == UNKNOWN {
                *slot = self.series.get_or_insert(src.series.get(key >> PRECISION_BITS_WIDTH));
            }
            *slot << PRECISION_BITS_WIDTH | (key & PRECISION_BITS_MASK)
        }));
        self.samples.extend_from_slice(&src.samples[start..end]);
        end
    }
}

#[cfg(test)]
mod tests;
