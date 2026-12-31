//! References to blocks found by searches.
use std::sync::Arc;

use anyhow::{Result, ensure};
use esm_util::bytesutil::resize_no_copy_may_overallocate;

use super::block::Block;
use super::block_header::BlockHeader;
use super::part::Part;

/// A reference to a part. The part isn't closed while there are references to it.
pub type PartRef = Arc<Part>;

/// A reference to a persisted block of time series data.
#[derive(Clone)]
pub struct BlockRef {
    p: PartRef,
    pub(super) bh: BlockHeader,
}

impl BlockRef {
    pub(super) fn new(p: PartRef) -> Self {
        Self { p, bh: BlockHeader::default() }
    }

    /// Restores the reference from its part and the data obtained via [`Self::marshal`].
    pub fn from_marshaled(p: PartRef, data: &[u8]) -> Result<Self> {
        let (bh, tail) = BlockHeader::unmarshal(data)?;
        ensure!(
            tail.is_empty(),
            "unexpected non-empty tail left after unmarshaling blockHeader; len(tail)={}; tail={tail:?}",
            tail.len()
        );
        Ok(Self { p, bh })
    }

    /// Appends marshaled reference without the part to `dst`.
    pub fn marshal(&self, dst: &mut Vec<u8>) {
        self.bh.marshal(dst);
    }

    pub fn header(&self) -> &BlockHeader {
        &self.bh
    }

    /// Returns the number of rows in the block.
    pub fn rows_count(&self) -> usize {
        self.bh.rows_count as usize
    }

    pub fn part_ref(&self) -> &PartRef {
        &self.p
    }

    /// Reads the marshaled block to `dst`.
    pub fn must_read_block(&self, dst: &mut Block) {
        dst.reset();
        dst.bh = self.bh;
        resize_no_copy_may_overallocate(&mut dst.timestamps_data, self.bh.timestamps_block_size as usize);
        self.p.read_timestamps_at(&mut dst.timestamps_data, self.bh.timestamps_block_offset);
        resize_no_copy_may_overallocate(&mut dst.values_data, self.bh.values_block_size as usize);
        self.p.read_values_at(&mut dst.values_data, self.bh.values_block_offset);
    }
}
