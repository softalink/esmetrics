//! Merging of parts.
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Context, Result};
use esm_fs::fs;
use esm_runtime::{clock, infof, memory, panicf};

use super::metrics::MergeStats;
use super::{MAX_INMEMORY_PARTS, TableInner, parts_file};
use crate::mergeset::background::{FILE_PARTS_LIMITER, INMEMORY_PARTS_LIMITER, Limiter};
use crate::mergeset::block_stream_reader::BlockStreamReader;
use crate::mergeset::block_stream_writer::BlockStreamWriter;
use crate::mergeset::encoding::InmemoryBlock;
use crate::mergeset::inmemory_part::InmemoryPart;
use crate::mergeset::merge::{ForciblyStopped, merge_block_streams};
use crate::mergeset::part_header::PartHeader;
use crate::mergeset::part_wrapper::{
    DEFAULT_PARTS_TO_MERGE, PartWrapper, Parts, contains, flush_to_disk_deadline, parts_size, take_parts_to_merge,
};

/// The maximum part size in bytes. Merging the parts of this summary size shouldn't take more than a day.
const MAX_PART_SIZE: u64 = 400_000_000_000;

/// Merges which take longer are logged.
const LONG_MERGE_NANOS: i64 = 30_000_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PartKind {
    Inmemory,
    File,
}

impl PartKind {
    fn limiter(self) -> &'static Limiter {
        match self {
            Self::Inmemory => &INMEMORY_PARTS_LIMITER,
            Self::File => &FILE_PARTS_LIMITER,
        }
    }
}

/// Up to 5% of the memory is allowed for in-memory parts.
pub(super) fn max_inmemory_part_size() -> u64 {
    let n = 0.05 * memory::allowed() as f64 / MAX_INMEMORY_PARTS as f64;
    (n as u64).max(1_000_000)
}

/// The maximum number of items in the parts which are kept in the OS page cache after creation.
///
/// Such parts are usually frequently accessed.
fn max_items_per_cached_part() -> u64 {
    // An item occupies ~4 bytes in a compressed part. No more than DEFAULT_PARTS_TO_MERGE/2 parts are expected
    // in the page cache before they are merged, and half of the memory must be left for lib/storage parts.
    (memory::remaining() as u64 / (4 * DEFAULT_PARTS_TO_MERGE as u64)).max(1_000_000)
}

fn compress_level(items_count: u64) -> i32 {
    /// The maximum number of items for every level. -5 is the minimum supported level.
    const LEVELS: [(u64, i32); 7] =
        [(1 << 16, -5), (1 << 17, -4), (1 << 18, -3), (1 << 19, -2), (1 << 20, -1), (1 << 22, 1), (1 << 25, 2)];
    LEVELS.iter().find(|&&(max_items, _)| items_count <= max_items).map_or(3, |&(_, level)| level)
}

impl TableInner {
    fn max_file_part_size(&self) -> u64 {
        // Divide the free space by the maximum number of concurrent merges.
        let n = fs::must_get_free_space(&self.path) / FILE_PARTS_LIMITER.concurrency as u64;
        n.min(MAX_PART_SIZE)
    }

    /// Returns the parts which are worth merging in the background now, marked as being in a merge.
    fn take_parts_to_merge(&self, kind: PartKind) -> Option<Parts> {
        if self.is_read_only.load(Ordering::Relaxed) {
            return None;
        }
        let max_out_bytes = self.max_file_part_size();
        let parts = self.parts.lock();
        if parts.is_stopped {
            return None;
        }
        let list = match kind {
            PartKind::Inmemory => &parts.inmemory,
            PartKind::File => &parts.file,
        };
        let pws = take_parts_to_merge(list, max_out_bytes);
        (!pws.is_empty()).then_some(pws)
    }

    /// Starts background merges if there is something to merge. No threads are used otherwise.
    pub(super) fn start_mergers(self: &Arc<Self>, kind: PartKind) {
        while let Some(pws) = self.take_parts_to_merge(kind) {
            self.spawn(move |tb| tb.run_merger(kind, pws));
        }
    }

    /// Merges `pws`, and then other parts of the same kind while it is worth it.
    fn run_merger(self: &Arc<Self>, kind: PartKind, pws: Parts) {
        let mut next = Some(pws);
        while let Some(pws) = next {
            match kind.limiter().run(|| self.merge_parts(pws, Some(&self.stop), false)) {
                Ok(dst_kind) if dst_kind != kind => self.start_mergers(dst_kind),
                Ok(_) => {}
                Err(e) if e.is::<ForciblyStopped>() => return,
                Err(e) => {
                    let kind = if kind == PartKind::File { "file" } else { "inmemory" };
                    panicf!("FATAL: unrecoverable error when merging {kind} parts in {:?}: {e:#}", self.path);
                }
            }
            next = self.take_parts_to_merge(kind);
        }
    }

    /// Merges `pws` to a single part and replaces them with it. Returns the kind of the resulting part.
    ///
    /// The result is stored to disk if `is_final`, if it is big or if one of `pws` is stored there.
    /// The merge is interrupted with [`ForciblyStopped`] if `stop` is set.
    ///
    /// All the `pws` must be marked as being in a merge. The mark is removed on errors.
    pub(super) fn merge_parts(&self, pws: Parts, stop: Option<&AtomicBool>, is_final: bool) -> Result<PartKind> {
        if pws.is_empty() {
            panicf!("BUG: empty pws cannot be passed to mergeParts()");
        }
        if pws.iter().any(|pw| !pw.is_in_merge()) {
            panicf!("BUG: partWrapper.isInMerge unexpectedly set to false");
        }
        let kind = if is_final || parts_size(&pws) > max_inmemory_part_size() || pws.iter().any(|pw| !pw.is_inmemory())
        {
            PartKind::File
        } else {
            PartKind::Inmemory
        };
        let start = clock::monotonic_nanos();
        let dst_path = self.path.join(format!("{:016X}", self.merge_idx.fetch_add(1, Ordering::Relaxed) + 1));

        let result = match (pws.as_slice(), pws[0].p.inmemory()) {
            ([_], Some(mp)) if is_final => {
                // Fast path: flush a single in-memory part to disk.
                mp.must_store_to_disk(&dst_path);
                Ok(PartWrapper::must_open_file_part(&dst_path))
            }
            _ => self.merge_to_new_part(&pws, kind, &dst_path, stop),
        };
        let pw_new = match result {
            Ok(pw_new) => pw_new,
            Err(e) => {
                let _parts = self.parts.lock();
                pws.iter().for_each(|pw| pw.set_in_merge(false));
                return Err(e);
            }
        };

        let nanos = clock::monotonic_nanos() - start;
        if nanos > LONG_MERGE_NANOS {
            log_long_merge(&pws, &pw_new, nanos as f64 / 1e9);
        }
        self.swap_src_with_dst_parts(pws, pw_new, kind);
        Ok(kind)
    }

    fn merge_to_new_part(
        &self,
        pws: &[Arc<PartWrapper>],
        kind: PartKind,
        dst_path: &Path,
        stop: Option<&AtomicBool>,
    ) -> Result<Arc<PartWrapper>> {
        let mut bsrs: Vec<_> = pws.iter().map(|pw| BlockStreamReader::from_part(&pw.p)).collect();
        let items_count = pws.iter().map(|pw| pw.p.ph.items_count).sum();
        let level = compress_level(items_count);
        match kind {
            PartKind::Inmemory => {
                let mut bsw = BlockStreamWriter::new_inmemory(level);
                let ph = self.merge_streams("", &mut bsw, &mut bsrs, &self.stats.inmemory, stop)?;
                let deadline = flush_to_disk_deadline(pws, self.flush_interval);
                Ok(PartWrapper::new_inmemory(bsw.finish_inmemory(ph), deadline))
            }
            PartKind::File => {
                let nocache = items_count > max_items_per_cached_part();
                let mut bsw = BlockStreamWriter::must_create_file_part(dst_path, nocache, level);
                let path = dst_path.display().to_string();
                // The files left after an error are deleted when the table is opened next time.
                let ph = self.merge_streams(&path, &mut bsw, &mut bsrs, &self.stats.file, stop)?;
                bsw.must_close();
                ph.must_write_metadata(dst_path);
                // Make sure the listing of the created directory is synced.
                fs::must_sync_path_and_parent_dir(dst_path);
                Ok(PartWrapper::must_open_file_part(dst_path))
            }
        }
    }

    fn merge_streams(
        &self,
        dst_path: &str,
        bsw: &mut BlockStreamWriter,
        bsrs: &mut [BlockStreamReader<'_>],
        stats: &MergeStats,
        stop: Option<&AtomicBool>,
    ) -> Result<PartHeader> {
        stats.active_merges.fetch_add(1, Ordering::Relaxed);
        let result = merge_block_streams(bsw, bsrs, self.prepare_block.as_ref(), stop, &stats.items_merged);
        stats.active_merges.fetch_sub(1, Ordering::Relaxed);
        stats.merges_count.fetch_add(1, Ordering::Relaxed);
        result.with_context(|| format!("cannot merge {} parts to {dst_path}", bsrs.len()))
    }

    /// Creates a part from blocks of raw items. Returns `None` if there are no items.
    pub(super) fn create_inmemory_part(&self, mut ibs: Vec<InmemoryBlock>) -> Option<Arc<PartWrapper>> {
        ibs.retain(|ib| !ib.items.is_empty());
        let mp = match ibs.as_mut_slice() {
            [] => return None,
            // Nothing to merge.
            [ib] => InmemoryPart::from_block(ib),
            _ => self.must_merge_into_inmemory_part(ibs.into_iter().map(BlockStreamReader::from_block).collect(), 0),
        };
        Some(PartWrapper::new_inmemory(mp, self.deadline()))
    }

    /// Merges non-empty in-memory `pws`, which aren't registered in the table yet.
    pub(super) fn must_merge_inmemory_parts_final(&self, mut pws: Parts) -> Arc<PartWrapper> {
        if pws.is_empty() {
            panicf!("BUG: pws must contain at least a single item");
        }
        if pws.len() == 1 {
            return pws.remove(0);
        }
        if pws.iter().any(|pw| !pw.is_inmemory()) {
            panicf!("BUG: unexpected file part");
        }
        let bsrs = pws.iter().map(|pw| BlockStreamReader::from_part(&pw.p)).collect();
        let mp = self.must_merge_into_inmemory_part(bsrs, pws.iter().map(|pw| pw.p.ph.items_count).sum());
        PartWrapper::new_inmemory(mp, flush_to_disk_deadline(&pws, self.flush_interval))
    }

    fn must_merge_into_inmemory_part(&self, mut bsrs: Vec<BlockStreamReader<'_>>, items_count: u64) -> InmemoryPart {
        let mut bsw = BlockStreamWriter::new_inmemory(compress_level(items_count));
        // The merge must not be interrupted, since this would lose the data.
        match self.merge_streams("", &mut bsw, &mut bsrs, &self.stats.inmemory, None) {
            Ok(ph) => bsw.finish_inmemory(ph),
            Err(e) => panicf!("FATAL: cannot merge inmemoryBlocks: {e:#}"),
        }
    }

    /// Atomically unregisters `pws` and registers `pw_new`.
    fn swap_src_with_dst_parts(&self, pws: Parts, pw_new: Arc<PartWrapper>, kind: PartKind) {
        let mut parts = self.parts.lock();
        let (inmemory_before, file_before) = (parts.inmemory.len(), parts.file.len());
        parts.inmemory.retain(|pw| !contains(&pws, pw));
        parts.file.retain(|pw| !contains(&pws, pw));
        let removed_inmemory = inmemory_before - parts.inmemory.len();
        let removed_file = file_before - parts.file.len();
        match kind {
            PartKind::Inmemory => parts.inmemory.push(pw_new),
            PartKind::File => parts.file.push(pw_new),
        }
        self.inmemory_parts_count.store(parts.inmemory.len(), Ordering::Relaxed);
        // The list is stored under the lock, since it may be updated by concurrent merges.
        if removed_file > 0 || kind == PartKind::File {
            parts_file::must_write_part_names(&parts.file, &self.path);
        }
        drop(parts);
        self.inmemory_parts_removed.notify_all();

        let removed = removed_inmemory + removed_file;
        if removed != pws.len() {
            panicf!("BUG: unexpected number of parts removed; got {removed}, want {}", pws.len());
        }
        // The old parts are deleted as soon as nobody uses them.
        pws.iter().for_each(|pw| pw.mark_for_deletion());
    }
}

fn log_long_merge(pws: &[Arc<PartWrapper>], pw_new: &PartWrapper, seconds: f64) {
    let src_items: u64 = pws.iter().map(|pw| pw.p.ph.items_count).sum();
    let src_blocks: u64 = pws.iter().map(|pw| pw.p.ph.blocks_count).sum();
    let dst = &pw_new.p;
    infof!(
        "merged ({} parts, {src_items} items, {src_blocks} blocks, {} bytes) into (1 part, {} items, {} blocks, {} bytes) in {seconds:.3} seconds at {} items/sec to {:?}",
        pws.len(),
        parts_size(pws),
        dst.ph.items_count,
        dst.ph.blocks_count,
        dst.size,
        (src_items as f64 / seconds) as u64,
        dst.path
    );
}
