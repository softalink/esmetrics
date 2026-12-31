//! Metrics of a partition.
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use super::{PartType, PartWrappers, Partition, PartitionIndex};
use crate::storage::part::IB_CACHE;

/// Statistics for merges to parts of the same type.
#[derive(Default)]
pub(super) struct Counters {
    pub(super) active_merges: AtomicU64,
    pub(super) merges_count: AtomicU64,
    pub(super) rows_merged: AtomicU64,
    pub(super) rows_deleted: AtomicU64,
}

#[derive(Default)]
pub(super) struct MergeCounters {
    inmemory: Counters,
    small: Counters,
    big: Counters,
}

impl MergeCounters {
    pub(super) fn get(&self, part_type: PartType) -> &Counters {
        match part_type {
            PartType::Inmemory => &self.inmemory,
            PartType::Small => &self.small,
            PartType::Big => &self.big,
        }
    }
}

/// Essential metrics for partitions. `M` holds metrics of the index.
#[derive(Clone, Debug, Default)]
pub struct PartitionMetrics<M> {
    pub pending_rows: u64,

    pub index_blocks_cache_size: u64,
    pub index_blocks_cache_size_bytes: u64,
    pub index_blocks_cache_size_max_bytes: u64,
    pub index_blocks_cache_requests: u64,
    pub index_blocks_cache_misses: u64,

    pub inmemory_size_bytes: u64,
    pub small_size_bytes: u64,
    pub big_size_bytes: u64,
    pub metaindex_size_bytes: u64,

    pub inmemory_rows_count: u64,
    pub small_rows_count: u64,
    pub big_rows_count: u64,

    pub inmemory_blocks_count: u64,
    pub small_blocks_count: u64,
    pub big_blocks_count: u64,

    pub inmemory_parts_count: u64,
    pub small_parts_count: u64,
    pub big_parts_count: u64,

    pub active_inmemory_merges: u64,
    pub active_small_merges: u64,
    pub active_big_merges: u64,

    pub inmemory_merges_count: u64,
    pub small_merges_count: u64,
    pub big_merges_count: u64,

    pub inmemory_rows_merged: u64,
    pub small_rows_merged: u64,
    pub big_rows_merged: u64,

    pub inmemory_rows_deleted: u64,
    pub small_rows_deleted: u64,
    pub big_rows_deleted: u64,

    pub inmemory_parts_ref_count: u64,
    pub small_parts_ref_count: u64,
    pub big_parts_ref_count: u64,

    pub scheduled_downsampling_partitions: u64,
    pub scheduled_downsampling_partitions_size: u64,

    pub index_db_metrics: M,
}

impl<M> PartitionMetrics<M> {
    /// Returns the total number of rows.
    pub fn total_rows_count(&self) -> u64 {
        self.pending_rows + self.inmemory_rows_count + self.small_rows_count + self.big_rows_count
    }
}

impl<I: PartitionIndex> Partition<I> {
    /// Adds the metrics of the partition to `m`.
    pub fn update_metrics(&self, m: &mut PartitionMetrics<I::Metrics>) {
        m.pending_rows += self.raw_rows.len() as u64;

        let is_dedup_scheduled = self.is_dedup_scheduled.load(Ordering::Relaxed);
        if is_dedup_scheduled {
            m.scheduled_downsampling_partitions += 1;
        }

        let mut metaindex_size = 0;
        let mut total_size = 0;
        let mut update = |pws: &PartWrappers, [rows, blocks, size, refs, count]: [&mut u64; 5]| {
            for pw in pws {
                *rows += pw.p.ph.rows_count;
                *blocks += pw.p.ph.blocks_count;
                *size += pw.p.size;
                *refs += Arc::strong_count(&pw.p) as u64;
                metaindex_size += pw.p.metaindex_size_bytes();
                total_size += pw.p.size;
            }
            *count += pws.len() as u64;
        };
        let parts = self.parts.lock();
        update(
            &parts.inmemory,
            [
                &mut m.inmemory_rows_count,
                &mut m.inmemory_blocks_count,
                &mut m.inmemory_size_bytes,
                &mut m.inmemory_parts_ref_count,
                &mut m.inmemory_parts_count,
            ],
        );
        update(
            &parts.small,
            [
                &mut m.small_rows_count,
                &mut m.small_blocks_count,
                &mut m.small_size_bytes,
                &mut m.small_parts_ref_count,
                &mut m.small_parts_count,
            ],
        );
        update(
            &parts.big,
            [
                &mut m.big_rows_count,
                &mut m.big_blocks_count,
                &mut m.big_size_bytes,
                &mut m.big_parts_ref_count,
                &mut m.big_parts_count,
            ],
        );
        drop(parts);
        m.metaindex_size_bytes += metaindex_size;
        if is_dedup_scheduled {
            m.scheduled_downsampling_partitions_size += total_size;
        }

        // The cache is shared by all the partitions.
        m.index_blocks_cache_size = IB_CACHE.len() as u64;
        m.index_blocks_cache_size_bytes = IB_CACHE.size_bytes() as u64;
        m.index_blocks_cache_size_max_bytes = IB_CACHE.size_max_bytes() as u64;
        m.index_blocks_cache_requests = IB_CACHE.requests();
        m.index_blocks_cache_misses = IB_CACHE.misses();

        let add = |c: &Counters, dst: [&mut u64; 4]| {
            for (dst, src) in dst.into_iter().zip([&c.active_merges, &c.merges_count, &c.rows_merged, &c.rows_deleted])
            {
                *dst += src.load(Ordering::Relaxed);
            }
        };
        add(
            &self.counters.inmemory,
            [
                &mut m.active_inmemory_merges,
                &mut m.inmemory_merges_count,
                &mut m.inmemory_rows_merged,
                &mut m.inmemory_rows_deleted,
            ],
        );
        add(
            &self.counters.small,
            [
                &mut m.active_small_merges,
                &mut m.small_merges_count,
                &mut m.small_rows_merged,
                &mut m.small_rows_deleted,
            ],
        );
        add(
            &self.counters.big,
            [&mut m.active_big_merges, &mut m.big_merges_count, &mut m.big_rows_merged, &mut m.big_rows_deleted],
        );

        self.idb.update_metrics(&mut m.index_db_metrics);
    }
}
