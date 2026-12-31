//! Search for blocks in a partition.
use std::borrow::Cow;
use std::sync::Arc;

use anyhow::{Context, Result, anyhow};

use super::block_ref::BlockRef;
use super::heap::MinHeap;
use super::part_search::PartSearch;
use super::partition::{Partition, PartitionIndex};
use super::time::TimeRange;
use super::tsid::Tsid;

/// Iterates over blocks of the given series in the given time range.
///
/// It holds references to the parts of the partition, so it must be dropped before closing the partition.
#[derive(Default)]
pub struct PartitionSearch {
    pss: Vec<PartSearch>,
    /// Indexes of non-exhausted searches in `pss` ordered by their current blocks.
    heap: MinHeap<(Tsid, i64), usize>,
    /// The index of the search with the current block; `None` before the first [`Self::next_block`] call.
    current: Option<usize>,
    /// The first error returned from [`Self::next_block`].
    err: Option<String>,
}

impl PartitionSearch {
    /// Starts the search in `pt` for the given sorted `tsids` and `tr`.
    pub fn new<I: PartitionIndex>(pt: &Partition<I>, tsids: &Arc<Vec<Tsid>>, tr: TimeRange) -> Result<Self> {
        if tsids.is_empty() || !pt.time_range().overlaps_with(tr) {
            // Fast path - there is nothing to search or the partition doesn't contain rows for the given time range.
            return Ok(Self::default());
        }

        let deleted_metric_ids = pt.idb().deleted_metric_ids();
        let mut tsids = Cow::Borrowed(tsids);
        if !deleted_metric_ids.is_empty() {
            let is_active = |tsid: &&Tsid| !deleted_metric_ids.has(tsid.metric_id);
            tsids = Cow::Owned(Arc::new(tsids.iter().filter(is_active).copied().collect()));
            if tsids.is_empty() {
                return Ok(Self::default());
            }
        }

        let mut pss = Vec::new();
        let mut items = Vec::new();
        for p in pt.get_parts(true) {
            let mut ps = PartSearch::new(p, Arc::clone(&tsids), tr);
            if ps.next_block().context("cannot initialize partition search")? {
                items.push((ps.block_ref.bh.sort_key(), pss.len()));
                pss.push(ps);
            }
        }
        Ok(Self { pss, heap: MinHeap::new(items), current: None, err: None })
    }

    /// Advances to the next block. Returns false if there are no more blocks.
    ///
    /// The blocks are sorted by (series id, minimum timestamp). Two subsequent blocks
    /// for the same series may contain overlapped time ranges.
    ///
    /// Errors are permanent.
    pub fn next_block(&mut self) -> Result<bool> {
        if let Some(e) = &self.err {
            return Err(anyhow!("{e}"));
        }
        if let Some(i) = self.current {
            let ps = &mut self.pss[i];
            match ps.next_block().context("cannot obtain the next block to search in the partition") {
                Ok(true) => self.heap.replace_top(ps.block_ref.bh.sort_key(), i),
                Ok(false) => self.heap.pop(),
                Err(e) => {
                    self.err = Some(format!("{e:#}"));
                    self.current = None;
                    return Err(e);
                }
            }
        }
        self.current = self.heap.peek().map(|(_, &i)| i);
        Ok(self.current.is_some())
    }

    /// Returns the current block after [`Self::next_block`] returned true.
    pub fn block_ref(&self) -> Option<&BlockRef> {
        self.current.map(|i| &self.pss[i].block_ref)
    }

    /// Returns the ordering key of the current block, for merging searches over multiple partitions.
    pub fn sort_key(&self) -> Option<(Tsid, i64)> {
        self.block_ref().map(|br| br.bh.sort_key())
    }
}

#[cfg(test)]
mod tests;
