//! Merging of block streams, which are sorted by (series id, timestamp).
use anyhow::{Context, Result};
use esm_runtime::panicf;

use super::block::Block;
use super::block_header::BlockHeader;
use super::block_stream_reader::BlockStreamReader;
use super::heap::MinHeap;
use super::tsid::Tsid;

/// Iterates over blocks from multiple readers ordered by (series id, the minimum timestamp).
pub(super) struct BlockStreamMerger<'a> {
    bsrs: &'a mut [BlockStreamReader],
    /// Indexes of non-exhausted readers ordered by their current blocks.
    heap: MinHeap<(Tsid, i64), usize>,
    /// Blocks with smaller timestamps are removed because of retention.
    retention_deadline: i64,
    /// The index of the reader with the current block; `None` before the first [`Self::next_block`] call.
    current: Option<usize>,
}

const NEXT_BLOCK_ERROR: &str = "cannot obtain the next block to merge";

impl<'a> BlockStreamMerger<'a> {
    pub(super) fn new(bsrs: &'a mut [BlockStreamReader], retention_deadline: i64) -> Result<Self> {
        let mut items = Vec::with_capacity(bsrs.len());
        for (i, bsr) in bsrs.iter_mut().enumerate() {
            if bsr.next_block().context(NEXT_BLOCK_ERROR)? {
                items.push((bsr.block.bh.sort_key(), i));
            }
        }
        Ok(Self { bsrs, heap: MinHeap::new(items), retention_deadline, current: None })
    }

    /// Returns the minimum timestamp to keep for the series with the given block header.
    pub(super) fn get_retention_deadline(&self, _bh: &BlockHeader) -> i64 {
        self.retention_deadline
    }

    /// Returns the current block. The caller may take its contents away.
    #[inline]
    pub(super) fn block(&mut self) -> &mut Block {
        match self.current {
            Some(i) => &mut self.bsrs[i].block,
            None => panicf!("BUG: next_block() must return true before calling block()"),
        }
    }

    /// Advances to the next block. Returns false if there are no more blocks.
    ///
    /// Two subsequent blocks for the same series may contain overlapped time ranges.
    #[inline]
    pub(super) fn next_block(&mut self) -> Result<bool> {
        if let Some(i) = self.current {
            let bsr = &mut self.bsrs[i];
            if bsr.next_block().context(NEXT_BLOCK_ERROR)? {
                self.heap.replace_top(bsr.block.bh.sort_key(), i);
            } else {
                self.heap.pop();
            }
        }
        self.current = self.heap.peek().map(|(_, &i)| i);
        Ok(self.current.is_some())
    }
}
