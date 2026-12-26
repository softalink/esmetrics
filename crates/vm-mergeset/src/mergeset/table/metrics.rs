//! Metrics of a table.
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use vm_cache::blockcache::Block;

use super::TableInner;
use crate::mergeset::part::{DATA_BLOCKS, DATA_BLOCKS_SPARSE, INDEX_BLOCKS, PartCache};
use crate::mergeset::raw_items::TOO_LONG_ITEMS_TOTAL;

/// Counters of the merges with one kind of destination parts.
#[derive(Default)]
pub(super) struct MergeStats {
    pub(super) active_merges: AtomicU64,
    pub(super) merges_count: AtomicU64,
    pub(super) items_merged: AtomicU64,
}

#[derive(Default)]
pub(super) struct Stats {
    pub(super) inmemory: MergeStats,
    pub(super) file: MergeStats,
    pub(super) items_added: AtomicU64,
    pub(super) items_added_size_bytes: AtomicU64,
    pub(super) inmemory_parts_limit_reached_count: AtomicU64,
}

/// Essential metrics for one or more tables.
#[derive(Clone, Debug, Default)]
pub struct TableMetrics {
    pub active_inmemory_merges: u64,
    pub active_file_merges: u64,

    pub inmemory_merges_count: u64,
    pub file_merges_count: u64,

    pub inmemory_items_merged: u64,
    pub file_items_merged: u64,

    pub items_added: u64,
    pub items_added_size_bytes: u64,

    pub inmemory_parts_limit_reached_count: u64,

    pub pending_items: u64,

    pub inmemory_parts_count: u64,
    pub file_parts_count: u64,

    pub inmemory_blocks_count: u64,
    pub file_blocks_count: u64,

    pub inmemory_items_count: u64,
    pub file_items_count: u64,

    pub inmemory_size_bytes: u64,
    pub file_size_bytes: u64,

    pub data_blocks_cache_size: u64,
    pub data_blocks_cache_size_bytes: u64,
    pub data_blocks_cache_size_max_bytes: u64,
    pub data_blocks_cache_requests: u64,
    pub data_blocks_cache_misses: u64,

    pub data_blocks_sparse_cache_size: u64,
    pub data_blocks_sparse_cache_size_bytes: u64,
    pub data_blocks_sparse_cache_size_max_bytes: u64,
    pub data_blocks_sparse_cache_requests: u64,
    pub data_blocks_sparse_cache_misses: u64,

    pub index_blocks_cache_size: u64,
    pub index_blocks_cache_size_bytes: u64,
    pub index_blocks_cache_size_max_bytes: u64,
    pub index_blocks_cache_requests: u64,
    pub index_blocks_cache_misses: u64,

    pub parts_ref_count: u64,

    pub too_long_items_dropped_total: u64,

    pub metaindex_size_bytes: u64,
}

impl TableMetrics {
    /// The total number of items in the table.
    pub fn total_items_count(&self) -> u64 {
        self.inmemory_items_count + self.file_items_count
    }
}

/// The size, size in bytes, maximum size in bytes, requests and misses of `cache`.
fn cache_stats<B: Block>(cache: &PartCache<B>) -> [u64; 5] {
    match cache.get_if_used() {
        Some(c) => {
            [c.len() as u64, c.size_bytes() as u64, c.size_max_bytes() as u64, c.requests(), c.misses()]
        }
        None => [0, 0, cache.max_size_bytes() as u64, 0, 0],
    }
}

impl TableInner {
    pub(super) fn update_metrics(&self, m: &mut TableMetrics) {
        let get = |x: &AtomicU64| x.load(Ordering::Relaxed);
        let stats = &self.stats;
        m.active_inmemory_merges += get(&stats.inmemory.active_merges);
        m.active_file_merges += get(&stats.file.active_merges);
        m.inmemory_merges_count += get(&stats.inmemory.merges_count);
        m.file_merges_count += get(&stats.file.merges_count);
        m.inmemory_items_merged += get(&stats.inmemory.items_merged);
        m.file_items_merged += get(&stats.file.items_merged);
        m.items_added += get(&stats.items_added);
        m.items_added_size_bytes += get(&stats.items_added_size_bytes);
        m.inmemory_parts_limit_reached_count += get(&stats.inmemory_parts_limit_reached_count);
        m.pending_items += self.raw_items.len() as u64;

        let parts = self.parts.lock();
        m.inmemory_parts_count += parts.inmemory.len() as u64;
        m.file_parts_count += parts.file.len() as u64;
        for pw in &parts.inmemory {
            m.inmemory_blocks_count += pw.p.ph.blocks_count;
            m.inmemory_items_count += pw.p.ph.items_count;
            m.inmemory_size_bytes += pw.p.size;
        }
        for pw in &parts.file {
            m.file_blocks_count += pw.p.ph.blocks_count;
            m.file_items_count += pw.p.ph.items_count;
            m.file_size_bytes += pw.p.size;
        }
        for pw in parts.inmemory.iter().chain(&parts.file) {
            m.metaindex_size_bytes += pw.p.metaindex.size_bytes() as u64;
            m.parts_ref_count += Arc::strong_count(pw) as u64;
        }
        drop(parts);

        // The caches are shared by all the tables, so their metrics aren't summed up.
        [
            m.data_blocks_cache_size,
            m.data_blocks_cache_size_bytes,
            m.data_blocks_cache_size_max_bytes,
            m.data_blocks_cache_requests,
            m.data_blocks_cache_misses,
        ] = cache_stats(&DATA_BLOCKS);
        [
            m.data_blocks_sparse_cache_size,
            m.data_blocks_sparse_cache_size_bytes,
            m.data_blocks_sparse_cache_size_max_bytes,
            m.data_blocks_sparse_cache_requests,
            m.data_blocks_sparse_cache_misses,
        ] = cache_stats(&DATA_BLOCKS_SPARSE);
        [
            m.index_blocks_cache_size,
            m.index_blocks_cache_size_bytes,
            m.index_blocks_cache_size_max_bytes,
            m.index_blocks_cache_requests,
            m.index_blocks_cache_misses,
        ] = cache_stats(&INDEX_BLOCKS);
        m.too_long_items_dropped_total = get(&TOO_LONG_ITEMS_TOTAL);
    }
}
