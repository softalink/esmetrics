//! Conversion of pending rows to in-memory parts, and flushing of in-memory parts to disk.
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Context, Result};
use vm_fs::fs;
use vm_runtime::{clock, panicf, throttled_warnf};

use super::concurrency::{BIG_PARTS, INMEMORY_PARTS, Semaphore, run_concurrently};
use super::merger::{get_compress_level_for_parts, get_flush_to_disk_deadline, get_max_inmemory_part_size};
use super::select::{get_parts_for_optimal_merge, get_parts_size};
use super::{DEFAULT_PARTS_TO_MERGE, PartType, PartWrapper, PartWrappers, Partition, PartitionIndex};
use crate::storage::block_stream_reader::BlockStreamReader;
use crate::storage::block_stream_writer::BlockStreamWriter;
use crate::storage::dedup::is_dedup_enabled;
use crate::storage::inmemory_part::InmemoryPart;
use crate::storage::merge::is_forcibly_stopped;
use crate::storage::part::Part;
use crate::storage::raw_row::{RawRows, RowsFilter};

impl<I: PartitionIndex> Partition<I> {
    /// Converts `rowss` to in-memory parts and merges them into the minimum number of parts.
    pub(super) fn flush_rowss_to_inmemory_parts(self: &Arc<Self>, mut rowss: Vec<RawRows>) {
        rowss.retain(|rows| !rows.is_empty());
        if rowss.is_empty() {
            return;
        }
        // Convert the buffers, which Go would merge right after converting them to separate parts, to a single part.
        let mut groups = Vec::new();
        while !rowss.is_empty() {
            let remaining = rowss.split_off(rowss.len().min(DEFAULT_PARTS_TO_MERGE));
            groups.push(std::mem::replace(&mut rowss, remaining));
        }
        let pws = run_concurrently(groups, &INMEMORY_PARTS, |rowss| self.must_create_inmemory_part(rowss));
        let mut pws: PartWrappers = pws.into_iter().flatten().collect();

        // Merge pws into a single in-memory part.
        let max_part_size = get_max_inmemory_part_size();
        while pws.len() > 1 {
            let (big, remaining) = self
                .must_merge_inmemory_parts(pws)
                .into_iter()
                .partition::<PartWrappers, _>(|pw| pw.p.size >= max_part_size);
            big.into_iter().for_each(|pw| self.add_to_inmemory_parts(pw));
            pws = remaining;
        }
        pws.into_iter().for_each(|pw| self.add_to_inmemory_parts(pw));
    }

    fn add_to_inmemory_parts(self: &Arc<Self>, pw: Arc<PartWrapper>) {
        let mut parts = self.parts.lock();
        parts.inmemory.push(pw);
        self.start_merger_locked(&parts, PartType::Inmemory);
    }

    /// Creates a new in-memory part from `rowss`, which cannot be empty.
    ///
    /// Like merges do, it drops deleted and outdated rows if there are multiple buffers.
    /// Returns `None` if nothing is left.
    fn must_create_inmemory_part(&self, mut rowss: Vec<RawRows>) -> Option<Arc<PartWrapper>> {
        let mp = if rowss.len() == 1 {
            InmemoryPart::from_raw_rowss(&mut rowss, None)
        } else {
            let rows_count: usize = rowss.iter().map(RawRows::len).sum();
            let filter = RowsFilter {
                deleted_metric_ids: &self.idb.deleted_metric_ids(),
                retention_deadline: self.get_retention_deadline(),
            };
            let counters = self.counters.get(PartType::Inmemory);
            counters.active_merges.fetch_add(1, Ordering::Relaxed);
            let mp = InmemoryPart::from_raw_rowss(&mut rowss, Some(filter));
            counters.active_merges.fetch_sub(1, Ordering::Relaxed);
            counters.merges_count.fetch_add(1, Ordering::Relaxed);
            counters.rows_merged.fetch_add(mp.ph.rows_count, Ordering::Relaxed);
            if !is_dedup_enabled() {
                // De-duplicated rows aren't counted as deleted.
                counters.rows_deleted.fetch_add(rows_count as u64 - mp.ph.rows_count, Ordering::Relaxed);
            }
            mp
        };
        rowss.into_iter().for_each(RawRows::recycle);
        if mp.ph.rows_count == 0 {
            return None;
        }

        // Make sure the part may be added.
        let ph = &mp.ph;
        let cannot_be_added = || format!("the part {ph} cannot be added to partition {:?}", self.small_parts_path);
        if ph.min_timestamp > ph.max_timestamp {
            panicf!(
                "BUG: {} because its MinTimestamp exceeds MaxTimestamp; {} vs {}",
                cannot_be_added(),
                ph.min_timestamp,
                ph.max_timestamp
            );
        }
        if ph.min_timestamp < self.tr.min_timestamp {
            panicf!(
                "BUG: {} because of too small MinTimestamp; got {}; want at least {}",
                cannot_be_added(),
                ph.min_timestamp,
                self.tr.min_timestamp
            );
        }
        if ph.max_timestamp > self.tr.max_timestamp {
            panicf!(
                "BUG: {} because of too big MaxTimestamp; got {}; want at most {}",
                cannot_be_added(),
                ph.max_timestamp,
                self.tr.max_timestamp
            );
        }
        Some(PartWrapper::new(Part::from_inmemory_part(Arc::new(mp)), get_flush_to_disk_deadline(&[])))
    }

    /// Merges in-memory parts, which aren't registered in the partition, in batches of optimal size.
    pub(super) fn must_merge_inmemory_parts(&self, mut pws: PartWrappers) -> PartWrappers {
        let mut batches = Vec::new();
        while !pws.is_empty() {
            let (to_merge, remaining) = get_parts_for_optimal_merge(pws);
            batches.push(to_merge);
            pws = remaining;
        }
        let results = run_concurrently(batches, &INMEMORY_PARTS, |batch| self.must_merge_inmemory_parts_final(batch));
        results.into_iter().flatten().collect()
    }

    /// Merges the given in-memory parts into a single new in-memory part.
    ///
    /// `pws` cannot be empty. If it contains only one part, then it is returned as is.
    ///
    /// Returns `None` if the merge results in an empty part, e.g., due to retention removing all the data.
    pub(super) fn must_merge_inmemory_parts_final(&self, mut pws: PartWrappers) -> Option<Arc<PartWrapper>> {
        if pws.len() == 1 {
            // Nothing to merge
            return pws.pop();
        }
        if pws.is_empty() {
            panicf!("BUG: pws must contain at least a single item");
        }

        let mut bsrs: Vec<_> = pws
            .iter()
            .map(|pw| match pw.p.inmemory_part() {
                Some(mp) => BlockStreamReader::from_inmemory_part(Arc::clone(mp)),
                None => panicf!("BUG: unexpected file part"),
            })
            .collect();

        // Determine the deadline before performing the actual merge in order to guarantee the correct deadline,
        // since the merge may take significant amounts of time.
        let flush_to_disk_deadline = get_flush_to_disk_deadline(&pws);

        let mut mp = InmemoryPart::default();
        let bsw = BlockStreamWriter::from_inmemory_part(&mut mp, get_compress_level_for_parts(&pws));
        // The merge shouldn't be interrupted on stop.
        let ph = self
            .merge_parts_internal(None, bsw, &mut bsrs, PartType::Inmemory, None)
            .unwrap_or_else(|e| panicf!("FATAL: cannot merge inmemoryBlocks: {e:#}"));
        if ph.blocks_count == 0 {
            return None;
        }
        mp.ph = ph;
        Some(PartWrapper::new(Part::from_inmemory_part(Arc::new(mp)), flush_to_disk_deadline))
    }

    pub(super) fn flush_pending_rows(self: &Arc<Self>, is_final: bool) {
        self.flush_pending_items.add(1);
        self.raw_rows.flush(|rowss| self.flush_rowss_to_inmemory_parts(rowss), is_final);
        self.flush_pending_items.done();
    }

    pub(super) fn flush_inmemory_rows_to_files(self: &Arc<Self>) {
        self.flush_pending_rows(true);
        self.flush_inmemory_parts_to_files(true);
    }

    /// Flushes in-memory parts with the reached deadline, or all of them if `is_final` is set.
    pub(super) fn flush_inmemory_parts_to_files(self: &Arc<Self>, is_final: bool) {
        let current_time = clock::monotonic_nanos();
        let parts = self.parts.lock();
        let pws: PartWrappers = parts
            .inmemory
            .iter()
            .filter(|pw| !pw.is_in_merge() && (is_final || pw.flush_to_disk_deadline < current_time))
            .cloned()
            .collect();
        pws.iter().for_each(|pw| pw.set_in_merge(true));
        drop(parts);

        if let Err(e) = self.merge_parts_to_files(pws, None, &INMEMORY_PARTS) {
            panicf!("FATAL: cannot merge in-memory parts: {e:#}");
        }
    }

    fn merge_parts_to_files(
        self: &Arc<Self>,
        mut pws: PartWrappers,
        stop: Option<&AtomicBool>,
        semaphore: &Semaphore,
    ) -> Result<()> {
        let n = pws.len();
        let mut batches = Vec::new();
        while !pws.is_empty() {
            let (to_merge, remaining) = get_parts_for_optimal_merge(pws);
            batches.push(to_merge);
            pws = remaining;
        }
        run_concurrently(batches, semaphore, |batch| self.merge_parts(batch, stop, true))
            .into_iter()
            .filter(|result| !result.as_ref().is_err_and(is_forcibly_stopped))
            .collect::<Result<()>>()
            .with_context(|| format!("cannot merge {n} parts optimally"))
    }

    /// Runs merge for all the parts of the partition. The merge is interrupted if `stop` is set.
    pub fn force_merge_all_parts(self: &Arc<Self>, stop: &AtomicBool) -> Result<()> {
        let pws = self.get_all_parts_for_merge();
        if pws.is_empty() {
            // Nothing to merge.
            return Ok(());
        }

        // Check whether there is enough disk space for merging pws.
        let new_part_size = get_parts_size(&pws);
        let max_out_bytes = fs::must_get_free_space(&self.big_parts_path);
        if new_part_size > max_out_bytes {
            let lt = vm_runtime::logger::with_throttler("forceMerge", std::time::Duration::from_secs(60));
            throttled_warnf!(
                lt,
                "cannot initiate force merge for the partition {}; additional space needed: {} bytes",
                self.name,
                new_part_size - max_out_bytes
            );
            self.release_parts_to_merge(&pws);
            return Ok(());
        }

        // The merge must run even for a single part. This allows applying the configured retention,
        // removing the deleted series and performing de-duplication if needed.
        let n = pws.len();
        self.merge_parts_to_files(pws, Some(stop), &BIG_PARTS)
            .with_context(|| format!("cannot force merge {n} parts from partition {:?}", self.name))
    }

    /// Marks all the parts as being in merge and returns them. Returns nothing if there are active merges.
    fn get_all_parts_for_merge(&self) -> PartWrappers {
        let parts = self.parts.lock();
        let all = || parts.inmemory.iter().chain(&parts.small).chain(&parts.big);
        if all().any(|pw| pw.is_in_merge()) {
            return Vec::new();
        }
        all().for_each(|pw| pw.set_in_merge(true));
        all().cloned().collect()
    }
}
