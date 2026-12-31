//! Search for blocks in a part.
use std::cell::RefCell;
use std::sync::Arc;

use anyhow::{Context, Result, anyhow};
use esm_cache::blockcache::Key;
use esm_encoding::encoding;
use esm_runtime::panicf;
use esm_util::bytesutil::resize_no_copy_may_overallocate;

use super::block_header::{BlockHeader, unmarshal_block_headers};
use super::block_ref::{BlockRef, PartRef};
use super::metaindex_row::MetaindexRow;
use super::part::{IB_CACHE, IndexBlock};
use super::time::TimeRange;
use super::tsid::Tsid;

thread_local! {
    /// Compressed and decompressed index blocks.
    static INDEX_BUFFERS: RefCell<(Vec<u8>, Vec<u8>)> = const { RefCell::new((Vec::new(), Vec::new())) };
}

/// Iterates over blocks of the given series in the given time range.
pub(super) struct PartSearch {
    /// The found block after a [`Self::next_block`] call. It holds the current series id between calls.
    pub(super) block_ref: BlockRef,
    /// Sorted ids to search.
    tsids: Arc<Vec<Tsid>>,
    /// The index of the id following the current one.
    tsid_idx: usize,
    tr: TimeRange,
    /// The index of the next metaindex row to check.
    metaindex_idx: usize,
    /// The current index block and the index of the next block header in it.
    index_block: Option<Arc<IndexBlock>>,
    bh_idx: usize,
    /// Set when there are no more ids to search.
    is_done: bool,
    /// The first error. The following calls return it instead of silently skipping the broken index block.
    err: Option<String>,
}

impl PartSearch {
    /// `tsids` must be sorted.
    pub(super) fn new(p: PartRef, tsids: Arc<Vec<Tsid>>, tr: TimeRange) -> Self {
        debug_assert!(tsids.is_sorted(), "BUG: tsids must be sorted; got {tsids:?}");
        let is_in_range = p.ph.min_timestamp <= tr.max_timestamp && p.ph.max_timestamp >= tr.min_timestamp;
        let mut ps = Self {
            block_ref: BlockRef::new(p),
            tsids,
            tsid_idx: 0,
            tr,
            metaindex_idx: 0,
            index_block: None,
            bh_idx: 0,
            is_done: false,
            err: None,
        };
        // Advance to the first id.
        ps.is_done = !is_in_range || !ps.next_tsid();
        ps
    }

    /// Advances to the next block. Returns false if there are no more blocks.
    ///
    /// The blocks are sorted by (series id, minimum timestamp). Two subsequent blocks
    /// for the same series may contain overlapped time ranges.
    ///
    /// Errors are permanent.
    pub(super) fn next_block(&mut self) -> Result<bool> {
        if let Some(e) = &self.err {
            return Err(anyhow!("{e}"));
        }
        while !self.is_done {
            if self.index_block.is_none() {
                self.index_block = match self.next_index_block() {
                    Ok(ib) => ib,
                    Err(e) => {
                        self.err = Some(format!("{e:#}"));
                        return Err(e);
                    }
                };
                self.bh_idx = 0;
            }
            let Some(ib) = self.index_block.take() else {
                self.is_done = true;
                break;
            };
            if self.search_block_headers(&ib.bhs) {
                if self.bh_idx < ib.bhs.len() {
                    self.index_block = Some(ib);
                }
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn next_tsid(&mut self) -> bool {
        let Some(&tsid) = self.tsids.get(self.tsid_idx) else {
            return false;
        };
        self.block_ref.bh.tsid = tsid;
        self.tsid_idx += 1;
        true
    }

    /// Returns false if there are no more ids.
    fn skip_tsids_smaller_than(&mut self, tsid: &Tsid) -> bool {
        if self.block_ref.bh.tsid >= *tsid {
            return true;
        }
        if !self.next_tsid() {
            return false;
        }
        if self.block_ref.bh.tsid >= *tsid {
            // Fast path: the next id isn't smaller than the tsid.
            return true;
        }
        // Slower path - binary search for the next id, which isn't smaller than the tsid.
        self.tsid_idx += self.tsids[self.tsid_idx..].partition_point(|t| t < tsid);
        self.next_tsid()
    }

    /// Returns the next index block which may contain the current or following ids.
    fn next_index_block(&mut self) -> Result<Option<Arc<IndexBlock>>> {
        let p = Arc::clone(self.block_ref.part_ref());
        while let Some(mr) = p.metaindex.get(self.metaindex_idx) {
            // Skip ids smaller than the minimum id from the remaining index blocks.
            if !self.skip_tsids_smaller_than(&mr.tsid) {
                return Ok(None);
            }
            // Invariant: the current id >= mr.tsid
            self.metaindex_idx +=
                skip_small_metaindex_rows(&p.metaindex[self.metaindex_idx..], &self.block_ref.bh.tsid);
            let mr = &p.metaindex[self.metaindex_idx];
            self.metaindex_idx += 1;

            if mr.max_timestamp < self.tr.min_timestamp || mr.min_timestamp > self.tr.max_timestamp {
                continue;
            }

            // Found the index block which may contain the required data for the current id and the time range.
            let key = Key { part: p.id, offset: mr.index_block_offset };
            if let Some(ib) = IB_CACHE.get_block(key) {
                return Ok(Some(ib));
            }
            // Slow path - actually read and unpack the index block.
            let ib = read_index_block(&p, mr).with_context(|| {
                format!(
                    "cannot read index block for part {:?} at offset {} with size {}",
                    p.ph.to_string(),
                    mr.index_block_offset,
                    mr.index_block_size
                )
            })?;
            let ib = Arc::new(ib);
            IB_CACHE.try_put_block(key, Arc::clone(&ib));
            return Ok(Some(ib));
        }
        Ok(None)
    }

    /// Searches for the next matching block in `bhs` starting from `bh_idx`.
    ///
    /// Returns false if nothing is found. Sets `is_done` if there are no more ids to search.
    fn search_block_headers(&mut self, bhs: &[BlockHeader]) -> bool {
        while let Some(bh) = bhs.get(self.bh_idx) {
            // Skip block headers with ids smaller than the current id.
            let tsid = self.block_ref.bh.tsid;
            if bh.tsid < tsid {
                self.bh_idx += bhs[self.bh_idx..].partition_point(|bh| bh.tsid < tsid);
                continue;
            }

            // Invariant: tsid <= bh.tsid
            if bh.tsid.metric_id != tsid.metric_id {
                // tsid < bh.tsid: no more blocks with the given id. Proceed to the next (bigger) id.
                if !self.skip_tsids_smaller_than(&bh.tsid) {
                    self.is_done = true;
                    return false;
                }
                continue;
            }

            // Found the block with the given id. Verify timestamp range.
            // While blocks for the same series are sorted by the minimum timestamp, they may contain
            // overlapped time ranges, so use linear search instead of binary search.
            if bh.max_timestamp < self.tr.min_timestamp {
                self.bh_idx += 1;
                continue;
            }
            if bh.min_timestamp > self.tr.max_timestamp {
                // Proceed to the next id, since the remaining blocks for the current id contain too big timestamps.
                if !self.next_tsid() {
                    self.is_done = true;
                    return false;
                }
                continue;
            }

            self.block_ref.bh = *bh;
            self.bh_idx += 1;
            return true;
        }
        false
    }
}

/// Returns the number of rows in `metaindex` which cannot contain `tsid`.
///
/// `metaindex` must be non-empty and its first id mustn't exceed `tsid`.
fn skip_small_metaindex_rows(metaindex: &[MetaindexRow], tsid: &Tsid) -> usize {
    if tsid.metric_id == metaindex[0].tsid.metric_id {
        return 0;
    }
    // The given id may be located in the row before the first one with bigger or equal id.
    // For example, the search must start from the following rows for metaindex rows [id10, id20, id30]:
    //
    //   * id11 -> id10
    //   * id20 -> id10, since id20 items may present in the index block [id10...id20]
    //   * id21 -> id20
    //   * id30 -> id20
    //   * id99 -> id30, since id99 items may be present in the index block [id30...idInf]
    match metaindex.partition_point(|mr| mr.tsid < *tsid) {
        0 => panicf!(
            "BUG: invariant violation: tsid cannot be smaller than metaindex[0]; got {tsid:?} vs {:?}",
            metaindex[0].tsid
        ),
        n => n - 1,
    }
}

fn read_index_block(p: &PartRef, mr: &MetaindexRow) -> Result<IndexBlock> {
    INDEX_BUFFERS.with_borrow_mut(|(compressed, data)| {
        resize_no_copy_may_overallocate(compressed, mr.index_block_size as usize);
        p.read_index_at(compressed, mr.index_block_offset);
        data.clear();
        encoding::decompress_zstd(data, compressed).context("cannot decompress index block")?;
        let bhs =
            unmarshal_block_headers(data, mr.block_headers_count as usize).context("cannot unmarshal index block")?;
        Ok(IndexBlock { bhs })
    })
}

#[cfg(test)]
pub(super) mod tests;
