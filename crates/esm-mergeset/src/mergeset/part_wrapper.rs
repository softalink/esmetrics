//! Parts registered in a table, and choosing which of them to merge.
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use esm_fs::fs;
use esm_runtime::{clock, panicf};

use super::inmemory_part::InmemoryPart;
use super::part::Part;

/// The default number of parts to merge at once.
///
/// This number has been obtained empirically: it gives the lowest possible overhead.
pub(super) const DEFAULT_PARTS_TO_MERGE: usize = 15;

/// The minimum ratio of the output size to the size of the biggest input part of a merge.
///
/// A higher value reduces write amplification and increases the number of unmerged parts.
const MIN_MERGE_MULTIPLIER: f64 = 1.7;

/// A part shared by its table, searches and merges. The part is closed with the last reference.
pub(super) struct PartWrapper {
    pub(super) p: Part,
    /// It is declared after `p`, so the files are closed before they are deleted.
    dir: PartDir,
    /// Whether the part is being merged. It is accessed under the lock of the table's parts.
    is_in_merge: AtomicBool,
    /// When an in-memory part must be flushed to disk, on the monotonic clock.
    pub(super) flush_to_disk_deadline: i64,
}

/// The directory of a part, which is deleted on drop if `must_drop` is set.
struct PartDir {
    path: PathBuf,
    /// It is set after the part is removed from the table.
    must_drop: AtomicBool,
}

impl Drop for PartDir {
    fn drop(&mut self) {
        // In-memory parts have no path.
        let has_files = !self.path.as_os_str().is_empty();
        if has_files && self.must_drop.load(Ordering::Acquire) && !std::thread::panicking() {
            fs::must_remove_dir(&self.path);
        }
    }
}

pub(super) type Parts = Vec<Arc<PartWrapper>>;

impl PartWrapper {
    pub(super) fn new_inmemory(mp: InmemoryPart, flush_to_disk_deadline: i64) -> Arc<Self> {
        Self::new(Part::from_inmemory(mp), flush_to_disk_deadline)
    }

    pub(super) fn must_open_file_part(path: &Path) -> Arc<Self> {
        Self::new(Part::must_open_file_part(path), i64::MAX)
    }

    #[cfg(test)]
    pub(super) fn for_test(p: Part) -> Arc<Self> {
        Self::new(p, i64::MAX)
    }

    fn new(p: Part, flush_to_disk_deadline: i64) -> Arc<Self> {
        let dir = PartDir { path: p.path.clone(), must_drop: AtomicBool::new(false) };
        Arc::new(Self { p, dir, is_in_merge: AtomicBool::new(false), flush_to_disk_deadline })
    }

    pub(super) fn is_inmemory(&self) -> bool {
        self.p.inmemory().is_some()
    }

    pub(super) fn is_in_merge(&self) -> bool {
        self.is_in_merge.load(Ordering::Relaxed)
    }

    pub(super) fn set_in_merge(&self, is_in_merge: bool) {
        if self.is_in_merge.swap(is_in_merge, Ordering::Relaxed) == is_in_merge {
            panicf!("BUG: isInMerge is already set to {is_in_merge} on the part {:?}", self.p.path);
        }
    }

    pub(super) fn mark_for_deletion(&self) {
        self.dir.must_drop.store(true, Ordering::Release);
    }
}

pub(super) fn contains(pws: &[Arc<PartWrapper>], pw: &Arc<PartWrapper>) -> bool {
    pws.iter().any(|x| Arc::ptr_eq(x, pw))
}

pub(super) fn parts_size(pws: &[Arc<PartWrapper>]) -> u64 {
    pws.iter().map(|pw| pw.p.size).sum()
}

/// The time `d` from now, on the monotonic clock.
pub(super) fn deadline_after(d: Duration) -> i64 {
    clock::monotonic_nanos().saturating_add(i64::try_from(d.as_nanos()).unwrap_or(i64::MAX))
}

/// The deadline for the part made of `pws`.
pub(super) fn flush_to_disk_deadline(pws: &[Arc<PartWrapper>], flush_interval: Duration) -> i64 {
    pws.iter().map(|pw| pw.flush_to_disk_deadline).fold(deadline_after(flush_interval), i64::min)
}

/// Returns the optimal parts to merge, marked as being in a merge. Their size doesn't exceed `max_out_bytes`.
pub(super) fn take_parts_to_merge(pws: &[Arc<PartWrapper>], max_out_bytes: u64) -> Parts {
    let free: Parts = pws.iter().filter(|pw| !pw.is_in_merge()).cloned().collect();
    let to_merge = parts_to_merge(free, DEFAULT_PARTS_TO_MERGE, max_out_bytes);
    to_merge.iter().for_each(|pw| pw.set_in_merge(true));
    to_merge
}

/// Splits `pws` into groups, each of which is optimal to merge.
pub(super) fn split_for_optimal_merge(mut pws: Parts) -> Vec<Parts> {
    let mut groups = Vec::new();
    while !pws.is_empty() {
        let group = parts_to_merge(pws.clone(), DEFAULT_PARTS_TO_MERGE, u64::MAX);
        if group.is_empty() {
            groups.push(pws);
            break;
        }
        pws.retain(|pw| !contains(&group, pw));
        groups.push(group);
    }
    groups
}

/// Finds the parts which give the lowest write amplification when merged. Returns nothing if it is too high.
fn parts_to_merge(mut src: Parts, max_parts_to_merge: usize, max_out_bytes: u64) -> Parts {
    if src.len() < 2 {
        return Parts::new();
    }
    // Filtering out too big parts reduces N for the O(N^2) algorithm below.
    let max_in_part_bytes = (max_out_bytes as f64 / MIN_MERGE_MULTIPLIER) as u64;
    src.retain(|pw| pw.p.size <= max_in_part_bytes);
    src.sort_by_key(|pw| pw.p.size);

    let max_src_parts = max_parts_to_merge.min(src.len());
    let min_src_parts = max_src_parts.div_ceil(2).max(2);
    let mut best: &[Arc<PartWrapper>] = &[];
    let mut max_m = 0.0;
    for n in min_src_parts..=max_src_parts {
        for a in src.windows(n) {
            let biggest = a[n - 1].p.size;
            if a[0].p.size * (n as u64) < biggest {
                // Too big difference in size results in unbalanced merges.
                continue;
            }
            let out_bytes = parts_size(a);
            if out_bytes > max_out_bytes {
                // The remaining parts are even bigger.
                break;
            }
            let m = out_bytes as f64 / biggest as f64;
            if m >= max_m {
                max_m = m;
                best = a;
            }
        }
    }
    let min_m = (max_parts_to_merge as f64 / 2.0).max(MIN_MERGE_MULTIPLIER);
    if max_m < min_m { Parts::new() } else { best.to_vec() }
}
