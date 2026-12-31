//! Decoding the timestamps of a block.
use anyhow::{Result, ensure};
use esm_encoding::encoding;
use esm_storage::storage::block_header::BlockHeader;

/// Decodes sorted timestamps, checking them in the same way as `Block::unmarshal_data` does.
pub(super) fn decode_timestamps(dst: &mut Vec<i64>, src: &[u8], bh: &BlockHeader) -> Result<()> {
    let mt = bh.timestamps_marshal_type;
    dst.clear();
    encoding::unmarshal_timestamps(dst, src, mt, bh.min_timestamp, bh.rows_count as usize)?;
    if bh.precision_bits < 64 {
        // Recover the order after lossy compression.
        encoding::ensure_non_decreasing_sequence(dst, bh.min_timestamp, bh.max_timestamp);
        return Ok(());
    }
    if mt.needs_validation() {
        ensure!(dst.is_sorted(), "timestamps aren't sorted");
        let (first, last) = (dst[0], dst[dst.len() - 1]);
        ensure!(
            first >= bh.min_timestamp && last <= bh.max_timestamp,
            "timestamps must be in the range [{}..{}]; got [{first}..{last}]",
            bh.min_timestamp,
            bh.max_timestamp
        );
    }
    Ok(())
}
