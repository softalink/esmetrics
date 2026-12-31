//! Merging of multiple parts into one.
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use anyhow::{Context, Result};
use esm_encoding::decimal;
use esm_runtime::panicf;
use esm_util::pool::Pool;
use esm_util::uint64set;

use super::block::{Block, MAX_ROWS_PER_BLOCK};
use super::block_stream_merger::BlockStreamMerger;
use super::block_stream_reader::BlockStreamReader;
use super::block_stream_writer::BlockStreamWriter;
use super::part_header::PartHeader;

/// The error returned when a merge is stopped before it is finished. Check for it with [`is_forcibly_stopped`].
#[derive(Debug)]
struct ForciblyStopped;

impl std::fmt::Display for ForciblyStopped {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("forcibly stopped")
    }
}

impl std::error::Error for ForciblyStopped {}

/// Returns true if `err` means that the merge was stopped via the `stop` flag.
pub fn is_forcibly_stopped(err: &anyhow::Error) -> bool {
    err.is::<ForciblyStopped>()
}

/// Merges `bsrs` into `bsw`, closes `bsw` and returns the header of the resulting part.
///
/// Returns an error for [`is_forcibly_stopped`] as soon as `stop` is set.
///
/// `rows_merged` and `rows_deleted` are periodically updated during the merge.
pub fn merge_block_streams(
    mut bsw: BlockStreamWriter<'_>,
    bsrs: &mut [BlockStreamReader],
    stop: Option<&AtomicBool>,
    dmis: &uint64set::Set,
    retention_deadline: i64,
    rows_merged: &AtomicU64,
    rows_deleted: &AtomicU64,
) -> Result<PartHeader> {
    let mut stats = Stats { rows_merged, rows_deleted, merged: 0, deleted: 0, blocks: 0 };
    let result = merge_block_streams_internal(&mut bsw, bsrs, stop, dmis, retention_deadline, &mut stats);
    drop(stats);
    let ph = bsw.must_close();
    result.map(|()| ph).with_context(|| {
        let names: Vec<_> = bsrs.iter().map(ToString::to_string).collect();
        format!("cannot merge {} streams: [{}]", names.len(), names.join(" "))
    })
}

/// Tracks the number of merged and deleted rows.
///
/// They are periodically propagated to the shared counters. This minimizes expensive updates of the counters
/// from concurrently running threads, see <https://github.com/VictoriaMetrics/VictoriaMetrics/issues/8682>
struct Stats<'a> {
    rows_merged: &'a AtomicU64,
    rows_deleted: &'a AtomicU64,
    merged: u64,
    deleted: u64,
    blocks: u32,
}

impl Stats<'_> {
    const BLOCKS_PER_UPDATE: u32 = 4096;

    fn register_block(&mut self) {
        self.blocks += 1;
        if self.blocks >= Self::BLOCKS_PER_UPDATE {
            self.flush();
        }
    }

    fn flush(&mut self) {
        self.rows_merged.fetch_add(std::mem::take(&mut self.merged), Ordering::Relaxed);
        self.rows_deleted.fetch_add(std::mem::take(&mut self.deleted), Ordering::Relaxed);
        self.blocks = 0;
    }
}

impl Drop for Stats<'_> {
    fn drop(&mut self) {
        self.flush();
    }
}

static BLOCKS: Pool<Block> = Pool::new(16);

/// A block from the pool.
struct PooledBlock(Block);

impl PooledBlock {
    fn get() -> Self {
        let mut b = BLOCKS.get_or(Block::default);
        b.reset();
        Self(b)
    }
}

impl Drop for PooledBlock {
    fn drop(&mut self) {
        self.0.release_big_buffers();
        BLOCKS.put(std::mem::take(&mut self.0));
    }
}

fn merge_block_streams_internal(
    bsw: &mut BlockStreamWriter<'_>,
    bsrs: &mut [BlockStreamReader],
    stop: Option<&AtomicBool>,
    dmis: &uint64set::Set,
    retention_deadline: i64,
    stats: &mut Stats<'_>,
) -> Result<()> {
    let has_deleted_metrics = !dmis.is_empty();
    let mut pending = PooledBlock::get();
    let mut tmp = PooledBlock::get();
    let (pending, tmp) = (&mut pending.0, &mut tmp.0);
    let mut is_pending_empty = true;

    let mut bsm = BlockStreamMerger::new(bsrs, retention_deadline).context(READ_BLOCK_ERROR)?;
    while bsm.next_block().context(READ_BLOCK_ERROR)? {
        stats.register_block();
        if stop.is_some_and(|stop| stop.load(Ordering::Relaxed)) {
            return Err(ForciblyStopped.into());
        }

        let bh = bsm.block().bh;
        let retention_deadline = bsm.get_retention_deadline(&bh);
        let b = bsm.block();
        if (has_deleted_metrics && dmis.has(bh.tsid.metric_id)) || bh.max_timestamp < retention_deadline {
            // Skip blocks for deleted metrics and blocks out of the given retention.
            stats.deleted += u64::from(bh.rows_count);
            continue;
        }
        if is_pending_empty {
            // Take the buffers of b instead of copying them, since b is overwritten by the next block anyway.
            std::mem::swap(pending, b);
            is_pending_empty = false;
            continue;
        }

        // Verify whether pending may be merged with b.
        let is_same_series = pending.bh.tsid.metric_id == bh.tsid.metric_id;
        if !is_same_series && bh.tsid < pending.bh.tsid {
            panicf!("BUG: the next TSID={:?} is smaller than the current TSID={:?}", bh.tsid, pending.bh.tsid);
        }
        if !is_same_series || (pending.too_big() && pending.bh.max_timestamp <= bh.min_timestamp) {
            // Fast path - the blocks belong to distinct series, or pending is too big and doesn't overlap with b.
            // Write pending and then deal with b.
            stats.merged += bsw.write_external_block(pending);
            std::mem::swap(pending, b);
            continue;
        }

        // Slow path - pending and b belong to the same time series, so they must be merged.
        merge_into_pending(pending, b, tmp, retention_deadline, &mut stats.deleted)
            .context("cannot unmarshal and calibrate scale for blocks to be merged")?;
        if pending.values.is_empty() {
            is_pending_empty = true;
            continue;
        }
        if pending.values.len() > MAX_ROWS_PER_BLOCK {
            // Write the first MAX_ROWS_PER_BLOCK rows and leave the rest in pending.
            let (timestamps, values) = pending.rows();
            tmp.init(
                pending.bh.tsid,
                &timestamps[..MAX_ROWS_PER_BLOCK],
                &values[..MAX_ROWS_PER_BLOCK],
                pending.bh.scale,
                pending.bh.precision_bits,
            );
            stats.merged += bsw.write_external_block(tmp);
            pending.timestamps.drain(..MAX_ROWS_PER_BLOCK);
            pending.values.drain(..MAX_ROWS_PER_BLOCK);
        }
        pending.fixup_timestamps();
    }
    if !is_pending_empty {
        stats.merged += bsw.write_external_block(pending);
    }
    Ok(())
}

const READ_BLOCK_ERROR: &str = "cannot read block to be merged";

/// Merges the rows of `b` into `pending`, which becomes unmarshaled and has no skipped rows.
///
/// The time range in the header of `pending` must be updated by the caller.
fn merge_into_pending(
    pending: &mut Block,
    b: &mut Block,
    tmp: &mut Block,
    retention_deadline: i64,
    rows_deleted: &mut u64,
) -> Result<()> {
    pending.unmarshal_data()?;
    let precision_bits = pending.bh.precision_bits.min(b.bh.precision_bits);

    let is_sequential = pending.bh.max_timestamp <= b.bh.min_timestamp;
    if is_sequential && pending.next_idx == 0 && pending.bh.min_timestamp >= retention_deadline {
        // Fast path - all the rows of b go after the rows of pending, so unmarshal them in place.
        // This is the usual case for recently ingested data.
        let n = pending.values.len();
        pending.append_marshaled(b)?;
        let (head, tail) = pending.values.split_at_mut(n);
        pending.bh.scale = decimal::calibrate_scale(head, pending.bh.scale, tail, b.bh.scale);
        pending.bh.precision_bits = precision_bits;
        return Ok(());
    }

    b.unmarshal_data()?;
    let scale = decimal::calibrate_scale(
        &mut pending.values[pending.next_idx..],
        pending.bh.scale,
        &mut b.values[b.next_idx..],
        b.bh.scale,
    );
    pending.bh.scale = scale;
    b.bh.scale = scale;
    tmp.reset();
    tmp.bh.tsid = b.bh.tsid;
    tmp.bh.scale = scale;
    tmp.bh.precision_bits = precision_bits;
    merge_blocks(tmp, pending, b, retention_deadline, rows_deleted);
    std::mem::swap(pending, tmp);
    Ok(())
}

/// Merges `ib1` and `ib2` to `ob`.
fn merge_blocks(ob: &mut Block, ib1: &mut Block, ib2: &mut Block, retention_deadline: i64, rows_deleted: &mut u64) {
    ib1.assert_mergeable(ib2);
    ib1.assert_unmarshaled();
    ib2.assert_unmarshaled();

    skip_samples_outside_retention(ib1, retention_deadline, rows_deleted);
    skip_samples_outside_retention(ib2, retention_deadline, rows_deleted);

    if ib1.bh.max_timestamp < ib2.bh.min_timestamp {
        // Fast path - ib1 values have smaller timestamps than ib2 values.
        append_rows(ob, ib1);
        append_rows(ob, ib2);
        return;
    }
    if ib2.bh.max_timestamp < ib1.bh.min_timestamp {
        // Fast path - ib2 values have smaller timestamps than ib1 values.
        append_rows(ob, ib2);
        append_rows(ob, ib1);
        return;
    }
    let (mut a, mut b) = (ib1.rows(), ib2.rows());
    while let (Some(_), Some(&ts2)) = (a.0.first(), b.0.first()) {
        let n = a.0.iter().take_while(|&&ts| ts <= ts2).count();
        ob.timestamps.extend_from_slice(&a.0[..n]);
        ob.values.extend_from_slice(&a.1[..n]);
        a = (&a.0[n..], &a.1[n..]);
        std::mem::swap(&mut a, &mut b);
    }
    for (timestamps, values) in [a, b] {
        ob.timestamps.extend_from_slice(timestamps);
        ob.values.extend_from_slice(values);
    }
}

fn skip_samples_outside_retention(b: &mut Block, retention_deadline: i64, rows_deleted: &mut u64) {
    if b.bh.min_timestamp >= retention_deadline {
        // Fast path - the block contains only samples with timestamps bigger than retention_deadline.
        return;
    }
    let n = b.rows().0.iter().take_while(|&&ts| ts < retention_deadline).count();
    *rows_deleted += n as u64;
    b.next_idx += n;
}

fn append_rows(ob: &mut Block, ib: &Block) {
    let (timestamps, values) = ib.rows();
    ob.timestamps.extend_from_slice(timestamps);
    ob.values.extend_from_slice(values);
}

#[cfg(test)]
mod tests;
