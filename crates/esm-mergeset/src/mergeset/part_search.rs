//! Searching in a single part.
use std::sync::Arc;

use anyhow::{Context, Result, anyhow};
use esm_cache::blockcache::Key;
use esm_util::bytesutil;

use super::block_header::{BlockHeader, IndexBlock};
use super::encoding::{InmemoryBlock, Item, StorageBlock, common_prefix_len};
use super::part::{DATA_BLOCKS, DATA_BLOCKS_SPARSE, INDEX_BLOCKS, Part};
use super::part_wrapper::PartWrapper;

#[cfg(test)]
mod tests;

/// The outcome of the last operation of a search. An error is permanent.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) enum State {
    #[default]
    Ok,
    Eof,
    Failed(String),
}

impl State {
    pub(super) fn from_result(result: Result<bool>) -> Self {
        match result {
            Ok(true) => Self::Ok,
            Ok(false) => Self::Eof,
            Err(e) => Self::Failed(format!("{e:#}")),
        }
    }

    /// Whether there may be more items.
    pub(super) fn check(&self) -> Result<bool> {
        match self {
            Self::Ok => Ok(true),
            Self::Eof => Ok(false),
            Self::Failed(e) => Err(anyhow!("{e}")),
        }
    }
}

/// A cursor over the items of a part.
#[derive(Default)]
pub(super) struct PartSearch {
    /// `None` if the search isn't initialized.
    pw: Option<Arc<PartWrapper>>,
    sparse: bool,
    state: State,

    /// The index of the next metaindex row.
    mr_idx: usize,
    idxb: Option<Arc<IndexBlock>>,
    /// The index of the next block header in `idxb`.
    bh_idx: usize,
    ib: Option<Arc<InmemoryBlock>>,
    /// The index of the next item in `ib`.
    ib_item_idx: usize,
    /// The current item in `ib`.
    item: Item,

    packed_index: Vec<u8>,
    sb: StorageBlock,
    /// These blocks are reused until they are put into the caches.
    tmp_ib: Arc<InmemoryBlock>,
    tmp_idxb: Arc<IndexBlock>,
}

impl PartSearch {
    /// Prepares for searching in `pw`. The buffers of the previous search are reused.
    pub(super) fn init(&mut self, pw: Arc<PartWrapper>, sparse: bool) {
        self.reset();
        self.pw = Some(pw);
        self.sparse = sparse;
    }

    /// Releases the part, but not the buffers.
    pub(super) fn reset(&mut self) {
        self.rewind();
        self.pw = None;
        self.state = State::Ok;
    }

    fn rewind(&mut self) {
        self.mr_idx = 0;
        self.idxb = None;
        self.bh_idx = 0;
        self.ib = None;
        self.ib_item_idx = 0;
        self.item = Item::default();
    }

    /// The item found by the last successful [`Self::next_item`].
    #[inline]
    pub(super) fn item(&self) -> &[u8] {
        self.ib.as_ref().map_or(&[], |ib| self.item.bytes(&ib.data))
    }

    /// Moves to the first item greater or equal to `k`, which is returned by the next [`Self::next_item`].
    pub(super) fn seek(&mut self, k: &[u8]) {
        if !matches!(self.state, State::Failed(_)) {
            let result = self.seek_internal(k);
            self.state = State::from_result(result);
        }
    }

    fn seek_internal(&mut self, k: &[u8]) -> Result<bool> {
        let Some(pw) = self.pw.clone() else { return Ok(false) };
        let p = &pw.p;
        if k > p.ph.last_item.as_slice() {
            return Ok(false);
        }
        if self.try_fast_seek(k) {
            return Ok(true);
        }
        self.rewind();
        if k <= p.ph.first_item.as_slice() {
            // The first item in the first block matches.
            return self.next_block(p);
        }

        // The given k may be located in the row before the first one with a bigger or equal first item.
        let rows = &p.metaindex.rows;
        self.mr_idx = rows.partition_point(|mr| p.metaindex.first_item(mr) < k).saturating_sub(1);
        if !self.next_index_block(p)? {
            return Ok(false);
        }
        // The same is true for blocks.
        if let Some(idxb) = &self.idxb {
            self.bh_idx = idxb.bhs.partition_point(|bh| idxb.first_item(bh) < k).saturating_sub(1);
        }
        if !self.next_block(p)? {
            return Ok(false);
        }
        if let Some(ib) = &self.ib {
            self.ib_item_idx = ib.lower_bound(0, k, common_prefix_len(&ib.common_prefix, k));
            if self.ib_item_idx < ib.items.len() {
                return Ok(true);
            }
        }
        // The item must be the first in the next block.
        self.next_block(p)
    }

    /// Tries to find `k` in the current block.
    fn try_fast_seek(&mut self, k: &[u8]) -> bool {
        let Some(ib) = &self.ib else { return false };
        let mut idx = self.ib_item_idx;
        if idx >= ib.items.len() {
            // The block is exhausted.
            return false;
        }
        if k > ib.bounds().1 {
            // The item is located in next blocks.
            return false;
        }
        // The item is located either in the current block or in previous blocks.
        idx = idx.saturating_sub(1);
        if k < ib.item(idx) {
            if idx == 0 || k < ib.item(0) {
                // The item is located in previous blocks.
                return false;
            }
            idx = 0;
        }
        self.ib_item_idx = ib.lower_bound(idx, k, common_prefix_len(&ib.common_prefix, k));
        true
    }

    /// Advances to the next item. Returns false if there are no more items.
    #[inline]
    pub(super) fn next_item(&mut self) -> Result<bool> {
        if self.state != State::Ok {
            return self.state.check();
        }
        if let Some(ib) = &self.ib
            && let Some(&item) = ib.items.get(self.ib_item_idx)
        {
            self.item = item;
            self.ib_item_idx += 1;
            return Ok(true);
        }
        self.next_item_slow()
    }

    #[cold]
    fn next_item_slow(&mut self) -> Result<bool> {
        let Some(pw) = self.pw.clone() else { return Ok(false) };
        let result = self.next_block(&pw.p).with_context(|| format!("error in {:?}", pw.p.path));
        self.state = State::from_result(result);
        if let Some(ib) = &self.ib
            && self.state == State::Ok
        {
            self.item = ib.items[0];
            self.ib_item_idx = 1;
        }
        self.state.check()
    }

    /// Reads the next block. Returns false if there are no more blocks.
    fn next_block(&mut self, p: &Part) -> Result<bool> {
        if self.idxb.as_ref().is_none_or(|idxb| self.bh_idx >= idxb.bhs.len()) && !self.next_index_block(p)? {
            return Ok(false);
        }
        let bh_idx = self.bh_idx;
        self.bh_idx += 1;
        // Release the previous block first, so its memory may be reused.
        self.ib = None;
        self.ib = Some(self.inmemory_block(p, bh_idx)?);
        self.ib_item_idx = 0;
        Ok(true)
    }

    /// Reads the next index block. Returns false if there are no more index blocks.
    fn next_index_block(&mut self, p: &Part) -> Result<bool> {
        let Some(mr) = p.metaindex.rows.get(self.mr_idx) else { return Ok(false) };
        self.mr_idx += 1;
        self.bh_idx = 0;
        self.idxb = None;

        let cache = INDEX_BLOCKS.get();
        let key = Key { part: p.id, offset: mr.index_block_offset };
        if let Some(idxb) = cache.get_block(key) {
            self.idxb = Some(idxb);
            return Ok(true);
        }
        bytesutil::resize_no_copy_may_overallocate(&mut self.packed_index, mr.index_block_size as usize);
        p.read_index_at(&mut self.packed_index, mr.index_block_offset);
        unshared(&mut self.tmp_idxb).unmarshal(&self.packed_index, mr.block_headers_count).with_context(|| {
            format!(
                "cannot read index block: cannot unmarshal block headers from index block (offset={}, size={})",
                mr.index_block_offset, mr.index_block_size
            )
        })?;
        let idxb = Arc::clone(&self.tmp_idxb);
        if cache.try_put_block(key, Arc::clone(&idxb)) {
            // The block is owned by the cache now.
            self.tmp_idxb = Arc::default();
        }
        self.idxb = Some(idxb);
        Ok(true)
    }

    /// Returns the block with the given header in the current index block.
    fn inmemory_block(&mut self, p: &Part, bh_idx: usize) -> Result<Arc<InmemoryBlock>> {
        let Some(idxb) = &self.idxb else { anyhow::bail!("BUG: missing index block") };
        let bh = &idxb.bhs[bh_idx];
        if bh.items_count == 1 {
            // There is no need in caching such blocks, since the item is stored in the header. Besides that,
            // they are empty on disk, so the next block has the same offset, which is the key in the cache.
            let ib = unshared(&mut self.tmp_ib);
            ib.unmarshal_single_item(idxb.common_prefix(bh), idxb.first_item(bh), bh.marshal_type);
            return Ok(Arc::clone(&self.tmp_ib));
        }
        if bh.items_block_size == 0 {
            // All the items are identical. Such blocks are also empty on disk, so they can't be cached.
            // Go caches them and returns their items instead of the items of the next block.
            read_inmemory_block(p, idxb, bh, &mut self.sb, unshared(&mut self.tmp_ib))?;
            return Ok(Arc::clone(&self.tmp_ib));
        }
        let cache = if self.sparse { DATA_BLOCKS_SPARSE.get() } else { DATA_BLOCKS.get() };
        let key = Key { part: p.id, offset: bh.items_block_offset };
        if let Some(ib) = cache.get_block(key) {
            return Ok(ib);
        }
        read_inmemory_block(p, idxb, bh, &mut self.sb, unshared(&mut self.tmp_ib))?;
        let ib = Arc::clone(&self.tmp_ib);
        if cache.try_put_block(key, Arc::clone(&ib)) {
            // The block is owned by the cache now.
            self.tmp_ib = Arc::default();
        }
        Ok(ib)
    }
}

/// Returns the reusable contents of `x`, or a new one if the old one is still in use.
fn unshared<T: Default>(x: &mut Arc<T>) -> &mut T {
    if Arc::get_mut(x).is_none() {
        *x = Arc::default();
    }
    Arc::get_mut(x).expect("BUG: a new Arc must be unique")
}

fn read_inmemory_block(
    p: &Part,
    idxb: &IndexBlock,
    bh: &BlockHeader,
    sb: &mut StorageBlock,
    ib: &mut InmemoryBlock,
) -> Result<()> {
    bytesutil::resize_no_copy_may_overallocate(&mut sb.items_data, bh.items_block_size as usize);
    p.read_items_at(&mut sb.items_data, bh.items_block_offset);
    bytesutil::resize_no_copy_may_overallocate(&mut sb.lens_data, bh.lens_block_size as usize);
    p.read_lens_at(&mut sb.lens_data, bh.lens_block_offset);
    ib.unmarshal_data(sb, idxb.first_item(bh), idxb.common_prefix(bh), bh.items_count, bh.marshal_type)
        .with_context(|| format!("cannot unmarshal storage block with {} items", bh.items_count))
}
