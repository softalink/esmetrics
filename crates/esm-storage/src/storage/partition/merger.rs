//! Merging of parts.
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Context, Result};
use esm_fs::fs;
use esm_runtime::{clock, infof, memory, panicf};

use super::concurrency::SMALL_PARTS;
use super::select::{contains, get_parts_size};
use super::{
    DEFAULT_PARTS_TO_MERGE, PartType, PartWrapper, PartWrappers, Partition, PartitionIndex, data_flush_interval,
    must_write_part_names,
};
use crate::storage::block_stream_reader::BlockStreamReader;
use crate::storage::block_stream_writer::BlockStreamWriter;
use crate::storage::dedup;
use crate::storage::inmemory_part::InmemoryPart;
use crate::storage::merge::merge_block_streams;
use crate::storage::part::Part;
use crate::storage::part_header::PartHeader;

/// The maximum size of big part.
///
/// This number limits the maximum time required for building big part. This time shouldn't exceed a few days.
const MAX_BIG_PART_SIZE: u64 = 1_000_000_000_000;

/// The maximum expected number of inmemory parts per partition.
///
/// The actual number of inmemory parts may exceed this value if in-memory mergers
/// cannot keep up with the rate of creating new in-memory parts.
const MAX_INMEMORY_PARTS: usize = 60;

pub(super) fn get_max_inmemory_part_size() -> u64 {
    // Allocate 10% of allowed memory for in-memory parts.
    let n = 0.1 * (memory::allowed() / MAX_INMEMORY_PARTS) as f64;
    (n as u64).max(1_000_000)
}

pub(super) fn get_max_out_bytes(path: &Path, workers_count: usize) -> u64 {
    // Do not subtract the reserved free disk space before calculating the result,
    // since this will result in sub-optimal merges - e.g. many small parts will be left unmerged.
    let n = fs::must_get_free_space(path);
    // Divide free space by the max number of concurrent merges.
    (n / workers_count as u64).min(MAX_BIG_PART_SIZE)
}

/// Returns the compression level for the part obtained by merging `pws`.
pub(super) fn get_compress_level_for_parts(pws: &[Arc<PartWrapper>]) -> i32 {
    let rows_count: u64 = pws.iter().map(|pw| pw.p.ph.rows_count).sum();
    let blocks_count: u64 = pws.iter().map(|pw| pw.p.ph.blocks_count).sum();
    get_compress_level(rows_count as f64 / blocks_count as f64)
}

/// Returns the compression level for the part obtained by merging parts with the given average block size.
pub(in crate::storage) fn get_compress_level(rows_per_block: f64) -> i32 {
    // See https://github.com/facebook/zstd/releases/tag/v1.3.4 about negative compression levels.
    const LEVELS: [(f64, i32); 5] = [(10.0, -5), (50.0, -2), (200.0, -1), (500.0, 1), (1000.0, 2)];
    LEVELS.iter().find(|(max_rows, _)| rows_per_block <= *max_rows).map_or(3, |&(_, level)| level)
}

/// Returns the monotonic time, when the part obtained by merging `pws` must be flushed to disk.
pub(super) fn get_flush_to_disk_deadline(pws: &[Arc<PartWrapper>]) -> i64 {
    let deadline = clock::monotonic_nanos() + data_flush_interval().as_nanos() as i64;
    pws.iter().filter(|pw| pw.p.is_inmemory()).map(|pw| pw.flush_to_disk_deadline).fold(deadline, i64::min)
}

/// Marks parts as not being in merge on drop.
struct MergeGuard<'a, I: PartitionIndex> {
    pt: &'a Partition<I>,
    pws: &'a [Arc<PartWrapper>],
}

impl<I: PartitionIndex> Drop for MergeGuard<'_, I> {
    fn drop(&mut self) {
        self.pt.release_parts_to_merge(self.pws);
    }
}

impl<I: PartitionIndex> Partition<I> {
    /// Returns the timestamp in milliseconds; older samples are outside the retention.
    pub(super) fn get_retention_deadline(&self) -> i64 {
        clock::now_millis() - self.env.retention_msecs
    }

    pub(super) fn get_max_big_part_size(&self) -> u64 {
        // Always use 4 workers for big merges due to historical reasons.
        // See https://github.com/VictoriaMetrics/VictoriaMetrics/issues/4915#issuecomment-1733922830
        get_max_out_bytes(&self.big_parts_path, 4)
    }

    fn get_max_small_part_size(&self) -> u64 {
        // Small parts are cached in the OS page cache, so limit their size by the remaining free RAM.
        let n = (memory::remaining() / DEFAULT_PARTS_TO_MERGE).max(10_000_000) as u64;
        // Make sure the output part fits available disk space for small parts.
        n.min(get_max_out_bytes(&self.small_parts_path, SMALL_PARTS.capacity))
    }

    pub(super) fn release_parts_to_merge(&self, pws: &[Arc<PartWrapper>]) {
        let _parts = self.parts.lock();
        for pw in pws {
            if !pw.is_in_merge() {
                panicf!("BUG: missing isInMerge flag on the part {:?}", pw.p.path());
            }
            pw.set_in_merge(false);
        }
    }

    /// Merges `pws` to a single resulting part. `pws` cannot be empty.
    ///
    /// Merging is stopped if `stop` is set.
    ///
    /// If `is_final` is set or if at least a single source part is stored on disk,
    /// then the resulting part is saved to disk.
    ///
    /// All the parts must be marked as being in merge. The mark is removed before returning from the function.
    pub(super) fn merge_parts(
        self: &Arc<Self>,
        pws: PartWrappers,
        stop: Option<&AtomicBool>,
        is_final: bool,
    ) -> Result<()> {
        if pws.is_empty() {
            panicf!("BUG: empty pws cannot be passed to mergeParts()");
        }
        if pws.iter().any(|pw| !pw.is_in_merge()) {
            panicf!("BUG: partWrapper.isInMerge unexpectedly set to false");
        }
        let _guard = MergeGuard { pt: self, pws: &pws };
        let start_time = clock::monotonic_nanos();

        // Initialize destination path.
        let dst_part_type = self.get_dst_part_type(&pws, is_final);
        let merge_idx = self.merge_idx.fetch_add(1, Ordering::Relaxed) + 1;
        let dst_part_path = self.get_dst_part_path(dst_part_type, merge_idx);

        if dst_part_path.is_some() && pws.iter().any(|pw| pw.p.is_inmemory()) {
            // The rows are about to survive a crash, so the index entries for them must survive too. Otherwise, the rows
            // are invisible, and they may hide other rows of the same series. The entries are added before the rows.
            // Go flushes the index and the rows independently.
            self.idb.flush_to_disk();
        }

        if let (Some(path), [pw]) = (&dst_part_path, &pws[..])
            && is_final
            && !dedup::is_dedup_enabled()
            && let Some(mp) = pw.p.inmemory_part()
        {
            // Fast path: flush a single in-memory part to disk.
            mp.must_store_to_disk(path);
            self.swap_src_with_dst_parts(&pws, Some(PartWrapper::new(Part::must_open(path), 0)), dst_part_type);
            return Ok(());
        }

        // Merge source parts to destination part.
        let mut bsrs = pws
            .iter()
            .map(|pw| match pw.p.inmemory_part() {
                Some(mp) => BlockStreamReader::from_inmemory_part(Arc::clone(mp)),
                None => BlockStreamReader::from_file_part(pw.p.path()),
            })
            .collect::<Vec<_>>();
        let compress_level = get_compress_level_for_parts(&pws);
        let pw_new = if let Some(path) = &dst_part_path {
            let nocache = dst_part_type == PartType::Big;
            let bsw = BlockStreamWriter::from_file_part(path, nocache, compress_level);
            let ph = self.merge_parts_internal(Some(path), bsw, &mut bsrs, dst_part_type, stop)?;
            // Make sure the created part directory listing is synced.
            fs::must_sync_path_and_parent_dir(path);
            if ph.rows_count == 0 {
                // The created part is empty. Remove it
                fs::must_remove_dir(path);
                None
            } else {
                Some(PartWrapper::new(Part::must_open(path), 0))
            }
        } else {
            let mut mp = InmemoryPart::default();
            let bsw = BlockStreamWriter::from_inmemory_part(&mut mp, compress_level);
            mp.ph = self.merge_parts_internal(None, bsw, &mut bsrs, dst_part_type, stop)?;
            (mp.ph.rows_count > 0)
                .then(|| PartWrapper::new(Part::from_inmemory_part(Arc::new(mp)), get_flush_to_disk_deadline(&pws)))
        };
        drop(bsrs);

        let dst = pw_new.as_ref().map_or((0, 0, 0), |pw| (pw.p.ph.rows_count, pw.p.ph.blocks_count, pw.p.size));
        // Atomically swap the source parts with the newly created part.
        self.swap_src_with_dst_parts(&pws, pw_new, dst_part_type);

        let duration_secs = (clock::monotonic_nanos() - start_time) as f64 / 1e9;
        if duration_secs > 30.0 {
            // Log stats for long merges.
            let src_rows_count: u64 = pws.iter().map(|pw| pw.p.ph.rows_count).sum();
            infof!(
                "merged ({} parts, {} rows, {} blocks, {} bytes) into (1 part, {} rows, {} blocks, {} bytes) in {:.3} seconds at {} rows/sec to {:?}",
                pws.len(),
                src_rows_count,
                pws.iter().map(|pw| pw.p.ph.blocks_count).sum::<u64>(),
                get_parts_size(&pws),
                dst.0,
                dst.1,
                dst.2,
                duration_secs,
                (src_rows_count as f64 / duration_secs) as u64,
                dst_part_path.unwrap_or_default()
            );
        }
        Ok(())
    }

    fn get_dst_part_type(&self, pws: &[Arc<PartWrapper>], is_final: bool) -> PartType {
        let dst_part_size = get_parts_size(pws);
        if dst_part_size > self.get_max_small_part_size() {
            return PartType::Big;
        }
        // If at least a single source part is located in file,
        // then the destination part must be in file for durability reasons.
        if is_final || dst_part_size > get_max_inmemory_part_size() || !pws.iter().all(|pw| pw.p.is_inmemory()) {
            return PartType::Small;
        }
        PartType::Inmemory
    }

    /// Returns `None` for in-memory parts.
    fn get_dst_part_path(&self, dst_part_type: PartType, merge_idx: u64) -> Option<PathBuf> {
        let dir = match dst_part_type {
            PartType::Inmemory => return None,
            PartType::Small => &self.small_parts_path,
            PartType::Big => &self.big_parts_path,
        };
        Some(dir.join(format!("{merge_idx:016X}")))
    }

    /// Merges `bsrs` to `bsw`. Writes the metadata of the part if `dst_part_path` is given.
    pub(super) fn merge_parts_internal(
        &self,
        dst_part_path: Option<&Path>,
        bsw: BlockStreamWriter<'_>,
        bsrs: &mut [BlockStreamReader],
        dst_part_type: PartType,
        stop: Option<&AtomicBool>,
    ) -> Result<PartHeader> {
        let counters = self.counters.get(dst_part_type);
        let retention_deadline = self.get_retention_deadline();
        let dmis = self.idb.deleted_metric_ids();
        let n = bsrs.len();

        counters.active_merges.fetch_add(1, Ordering::Relaxed);
        let result = merge_block_streams(
            bsw,
            bsrs,
            stop,
            &dmis,
            retention_deadline,
            &counters.rows_merged,
            &counters.rows_deleted,
        );
        counters.active_merges.fetch_sub(1, Ordering::Relaxed);
        counters.merges_count.fetch_add(1, Ordering::Relaxed);

        let path = dst_part_path.unwrap_or(Path::new(""));
        let mut ph = result.with_context(|| format!("cannot merge {n} parts to {}", path.display()))?;
        if dst_part_path.is_some() {
            ph.min_dedup_interval = dedup::get_dedup_interval();
            ph.must_write_metadata(path);
        }
        Ok(ph)
    }

    /// Atomically unregisters old parts `pws` and adds the new part `pw_new` instead of them.
    pub(super) fn swap_src_with_dst_parts(
        self: &Arc<Self>,
        pws: &[Arc<PartWrapper>],
        pw_new: Option<Arc<PartWrapper>>,
        dst_part_type: PartType,
    ) {
        let mut parts = self.parts.lock();
        let mut remove = |part_type| {
            let list = parts.list_mut(part_type);
            let n = list.len();
            list.retain(|pw| !contains(pws, pw));
            n - list.len()
        };
        let removed_inmemory_parts = remove(PartType::Inmemory);
        let removed_file_parts = remove(PartType::Small) + remove(PartType::Big);
        let is_file_part_added = pw_new.is_some() && dst_part_type != PartType::Inmemory;
        if let Some(pw_new) = pw_new {
            parts.list_mut(dst_part_type).push(pw_new);
            self.start_merger_locked(&parts, dst_part_type);
        }

        // Atomically store the updated list of file-based parts on disk.
        // This must be performed under the lock in order to prevent from races
        // when multiple concurrently running threads update the list.
        if removed_file_parts > 0 || is_file_part_added {
            must_write_part_names(&parts.small, &parts.big, &self.small_parts_path);
        }
        drop(parts);

        let removed_parts = removed_inmemory_parts + removed_file_parts;
        if removed_parts != pws.len() {
            panicf!("BUG: unexpected number of parts removed; got {removed_parts}, want {}", pws.len());
        }

        // Mark old parts as must be deleted, so they are deleted as soon as nobody uses them.
        pws.iter().for_each(|pw| pw.p.set_must_drop());
    }
}
