//! Merging sorted streams of blocks into one.
use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use anyhow::{Context, Result, bail};
use esm_runtime::panicf;
use esm_util::fasttime;

use super::block_stream_reader::BlockStreamReader;
use super::block_stream_writer::BlockStreamWriter;
use super::encoding::{InmemoryBlock, Item, hex_upper};
use super::heap;
use super::part_header::PartHeader;

#[cfg(test)]
mod tests;

/// Transforms the items of a block in place: `f(data, items)`.
///
/// It is called during merges before a full block is written. The resulting items must be sorted,
/// and the first and the last items must be unchanged.
pub type PrepareBlockCallback = Arc<dyn Fn(&mut Vec<u8>, &mut Vec<Item>) + Send + Sync>;

/// The error returned by [`merge_block_streams`] if it was asked to stop.
#[derive(Debug)]
pub(super) struct ForciblyStopped;

impl fmt::Display for ForciblyStopped {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("forcibly stopped")
    }
}

impl std::error::Error for ForciblyStopped {}

/// Merges `bsrs` into `bsw`, which must be closed by the caller, and returns the header of the resulting part.
///
/// Returns [`ForciblyStopped`] as soon as `stop` is set. The number of merged items is added to
/// `items_merged` during the merge.
pub(super) fn merge_block_streams(
    bsw: &mut BlockStreamWriter,
    bsrs: &mut [BlockStreamReader<'_>],
    prepare_block: Option<&PrepareBlockCallback>,
    stop: Option<&AtomicBool>,
    items_merged: &AtomicU64,
) -> Result<PartHeader> {
    let mut heap = Vec::with_capacity(bsrs.len());
    for (i, bsr) in bsrs.iter_mut().enumerate() {
        match bsr.next_block() {
            Ok(true) => heap.push(i as u32),
            Ok(false) => {}
            Err(e) => {
                return Err(e.context(format!("cannot obtain the next block from blockStreamReader {bsr}")))
                    .context("cannot initialize blockStreamMerger");
            }
        }
    }
    if heap.is_empty() {
        bail!("cannot initialize blockStreamMerger: bsrHeap cannot be empty");
    }
    let mut bsm = BlockStreamMerger {
        bsw,
        prepare_block,
        ib: InmemoryBlock::default(),
        ph: PartHeader::default(),
        first_item: Vec::new(),
        last_item: Vec::new(),
        items_merged,
        pending_items_merged: 0,
        next_stats_update: 0,
    };
    let result = bsm.merge(bsrs, heap, stop);
    bsm.update_stats();
    let ph = bsm.ph;
    result.map(|()| ph).with_context(|| {
        let names: Vec<String> = bsrs.iter().map(ToString::to_string).collect();
        format!("cannot merge {} block streams: [{}]", bsrs.len(), names.join(" "))
    })
}

struct BlockStreamMerger<'a> {
    bsw: &'a mut BlockStreamWriter,
    prepare_block: Option<&'a PrepareBlockCallback>,
    /// The block with pending items.
    ib: InmemoryBlock,
    ph: PartHeader,

    /// Copies for the consistency checks after `prepare_block`.
    first_item: Vec<u8>,
    last_item: Vec<u8>,

    items_merged: &'a AtomicU64,
    /// Not yet added to `items_merged`, which is shared by concurrent merges.
    pending_items_merged: u64,
    next_stats_update: u64,
}

impl BlockStreamMerger<'_> {
    /// `heap` holds the indexes of the non-empty `bsrs`.
    fn merge(
        &mut self,
        bsrs: &mut [BlockStreamReader<'_>],
        mut heap: Vec<u32>,
        stop: Option<&AtomicBool>,
    ) -> Result<()> {
        fn less(bsrs: &[BlockStreamReader<'_>]) -> impl Fn(u32, u32) -> bool {
            |a, b| bsrs[a as usize].curr_item() < bsrs[b as usize].curr_item()
        }
        heap::init(&mut heap, less(bsrs));
        while let Some(&top) = heap.first() {
            if stop.is_some_and(|stop| stop.load(Ordering::Relaxed)) {
                return Err(ForciblyStopped.into());
            }
            let next_item = heap::second(&heap, less(bsrs)).map(|i| bsrs[i as usize].curr_item());
            let next_idx = self.add_items_up_to(&bsrs[top as usize], next_item);
            let bsr = &mut bsrs[top as usize];
            bsr.curr_item_idx = next_idx;
            if next_idx == bsr.block.items.len() && !bsr.next_block().context("cannot read storageBlock")? {
                heap::pop(&mut heap, less(bsrs));
            } else {
                heap::fix_top(&mut heap, less(bsrs));
            }
        }
        // Write the last (maybe incomplete) block.
        self.flush_ib();
        Ok(())
    }

    /// Adds the items of `bsr` which aren't bigger than `next_item`, and returns the index of the first item left.
    fn add_items_up_to(&mut self, bsr: &BlockStreamReader<'_>, next_item: Option<&[u8]>) -> usize {
        let block = &bsr.block;
        // There is no need in comparing every item if the last one isn't bigger than next_item.
        let limit = next_item.filter(|&next| block.bounds().1 > next);
        for (i, it) in block.items.iter().enumerate().skip(bsr.curr_item_idx) {
            let item = it.bytes(&block.data);
            if limit.is_some_and(|limit| item > limit) {
                return i;
            }
            if !self.ib.add(item) {
                self.flush_ib();
                if !self.ib.add(item) {
                    panicf!("BUG: cannot add an item with length {} to an empty block", item.len());
                }
            }
        }
        block.items.len()
    }

    fn update_stats(&mut self) {
        self.items_merged.fetch_add(self.pending_items_merged, Ordering::Relaxed);
        self.pending_items_merged = 0;
    }

    fn flush_ib(&mut self) {
        if self.ib.items.is_empty() {
            return;
        }
        self.pending_items_merged += self.ib.items.len() as u64;
        // Update the shared counter about once per second.
        let now = fasttime::unix_timestamp();
        if now > self.next_stats_update {
            self.update_stats();
            self.next_stats_update = now + 1;
        }

        self.prepare_ib();
        if self.ib.items.is_empty() {
            self.ib.reset();
            return;
        }
        let (first_item, last_item) = self.ib.bounds();
        if self.ph.blocks_count == 0 {
            self.ph.first_item.extend_from_slice(first_item);
        }
        self.ph.last_item.clear();
        self.ph.last_item.extend_from_slice(last_item);
        self.ph.items_count += self.ib.items.len() as u64;
        self.ph.blocks_count += 1;
        self.bsw.write_block(&mut self.ib);
        self.ib.reset();
    }

    /// Calls `prepare_block` for the pending items and verifies the result.
    fn prepare_ib(&mut self) {
        let Some(prepare_block) = self.prepare_block else { return };
        let (first_item, last_item) = self.ib.bounds();
        self.first_item.clear();
        self.first_item.extend_from_slice(first_item);
        self.last_item.clear();
        self.last_item.extend_from_slice(last_item);
        prepare_block(&mut self.ib.data, &mut self.ib.items);
        if self.ib.items.is_empty() {
            return;
        }
        let (first_item, last_item) = self.ib.bounds();
        if first_item < self.first_item.as_slice() {
            panicf!(
                "BUG: prepareBlock must return the first item bigger or equal to the original first item;\ngot\n{}\nwant\n{}",
                hex_upper(first_item),
                hex_upper(&self.first_item)
            );
        }
        if last_item > self.last_item.as_slice() {
            panicf!(
                "BUG: prepareBlock must return the last item smaller or equal to the original last item;\ngot\n{}\nwant\n{}",
                hex_upper(last_item),
                hex_upper(&self.last_item)
            );
        }
        // This check is too expensive for production.
        if cfg!(debug_assertions) && !self.ib.is_sorted() {
            panicf!("BUG: prepareBlock must return sorted items;\ngot\n{}", self.ib.debug_items_string());
        }
    }
}
