//! Search for blocks in all the partitions of a table.
use std::sync::Arc;

use anyhow::{Context, Result, anyhow};
use esm_runtime::clock;

use super::block_ref::BlockRef;
use super::heap::MinHeap;
use super::partition_search::PartitionSearch;
use super::table::{PartitionRef, Table};
use super::time::TimeRange;
use super::tsid::Tsid;

/// Iterates over blocks of the given series in the given time range.
///
/// It must be dropped before closing the table.
pub struct TableSearch {
    /// It must be declared before `_ptws`, since it must be dropped before closing the partitions.
    ptss: Vec<PartitionSearch>,
    /// Indexes of non-exhausted searches in `ptss` ordered by their current blocks.
    heap: MinHeap<(Tsid, i64), usize>,
    /// The index of the search with the current block; `None` before the first [`Self::next_block`] call.
    current: Option<usize>,
    /// The first error returned from [`Self::next_block`].
    err: Option<String>,
    _ptws: Vec<PartitionRef>,
}

impl TableSearch {
    /// Starts the search in `tb` for the given sorted `tsids`.
    pub fn new(tb: &Table, tsids: &Arc<Vec<Tsid>>, mut tr: TimeRange) -> Result<Self> {
        // Do not return data older than the retention.
        let now = clock::now_secs() as i64 * 1000;
        tr.min_timestamp = tr.min_timestamp.max(now - tb.retention_msecs());

        let ptws = if tsids.is_empty() { Vec::new() } else { tb.get_partitions(tr) };
        let mut ptss = Vec::with_capacity(ptws.len());
        let mut items = Vec::with_capacity(ptws.len());
        for ptw in &ptws {
            let mut pts = PartitionSearch::new(ptw.pt(), tsids, tr).context("cannot initialize table search")?;
            pts.next_block().context("cannot initialize table search")?;
            if let Some(key) = pts.sort_key() {
                items.push((key, ptss.len()));
                ptss.push(pts);
            }
        }
        Ok(Self { ptss, heap: MinHeap::new(items), current: None, err: None, _ptws: ptws })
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
            let pts = &mut self.ptss[i];
            if let Err(e) = pts.next_block() {
                let e = e.context("cannot obtain the next block to search in the table");
                self.err = Some(format!("{e:#}"));
                self.current = None;
                return Err(e);
            }
            match pts.sort_key() {
                Some(key) => self.heap.replace_top(key, i),
                None => self.heap.pop(),
            }
        }
        self.current = self.heap.peek().map(|(_, &i)| i);
        Ok(self.current.is_some())
    }

    /// Returns the current block after [`Self::next_block`] returned true.
    pub fn block_ref(&self) -> Option<&BlockRef> {
        self.current.and_then(|i| self.ptss[i].block_ref())
    }
}

#[cfg(test)]
mod tests;
