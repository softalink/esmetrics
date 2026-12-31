//! Selection of parts for merging.
use std::sync::Arc;

use esm_runtime::panicf;

use super::{DEFAULT_PARTS_TO_MERGE, PartWrapper, PartWrappers};

/// The minimum multiplier for the size of the output part compared to the size of the maximum input part.
///
/// Higher value reduces write amplification (disk write IO induced by the merge),
/// while increases the number of unmerged parts.
/// The 1.7 is good enough for production workloads.
const MIN_MERGE_MULTIPLIER: f64 = 1.7;

pub(super) fn get_parts_size(pws: &[Arc<PartWrapper>]) -> u64 {
    pws.iter().map(|pw| pw.p.size).sum()
}

/// Returns optimal parts to merge from `pws` and marks them as being in merge.
///
/// The summary size of the returned parts is limited by `max_out_bytes`.
pub(super) fn get_parts_to_merge(pws: &PartWrappers, max_out_bytes: u64) -> PartWrappers {
    let idle: PartWrappers = pws.iter().filter(|pw| !pw.is_in_merge()).cloned().collect();
    let mut to_merge = Vec::new();
    append_parts_to_merge(&mut to_merge, &idle, DEFAULT_PARTS_TO_MERGE, max_out_bytes);
    for pw in &to_merge {
        pw.set_in_merge(true);
    }
    to_merge
}

/// Splits `pws` into the parts for optimal merge and the remaining parts.
pub(super) fn get_parts_for_optimal_merge(mut pws: PartWrappers) -> (PartWrappers, PartWrappers) {
    let mut to_merge = Vec::new();
    append_parts_to_merge(&mut to_merge, &pws, DEFAULT_PARTS_TO_MERGE, u64::MAX);
    if to_merge.is_empty() {
        return (pws, Vec::new());
    }
    pws.retain(|pw| !contains(&to_merge, pw));
    (to_merge, pws)
}

pub(super) fn contains(pws: &[Arc<PartWrapper>], pw: &Arc<PartWrapper>) -> bool {
    pws.iter().any(|x| Arc::ptr_eq(x, pw))
}

/// Appends optimal parts to merge from `src` to `dst`.
pub(super) fn append_parts_to_merge(
    dst: &mut PartWrappers,
    src: &PartWrappers,
    max_parts_to_merge: usize,
    max_out_bytes: u64,
) {
    if src.len() < 2 {
        // There is no need in merging zero or one part :)
        return;
    }
    if max_parts_to_merge < 2 {
        panicf!("BUG: maxPartsToMerge cannot be smaller than 2; got {max_parts_to_merge}");
    }

    // Filter out too big parts. This should reduce N for O(N^2) algorithm below.
    let max_in_part_bytes = (max_out_bytes as f64 / MIN_MERGE_MULTIPLIER) as u64;
    let mut src: PartWrappers = src.iter().filter(|pw| pw.p.size <= max_in_part_bytes).cloned().collect();

    // Sort parts by size and backwards timestamp. This should improve adjacent points' locality in the merged parts.
    src.sort_by_key(|pw| (pw.p.size, std::cmp::Reverse(pw.p.ph.min_timestamp)));

    let max_src_parts = max_parts_to_merge.min(src.len());
    let min_src_parts = max_src_parts.div_ceil(2).max(2);

    // Exhaustive search for parts giving the lowest write amplification when merged.
    let mut best: &[Arc<PartWrapper>] = &[];
    let mut max_m = 0.0;
    for n in min_src_parts..=max_src_parts {
        for a in src.windows(n) {
            let max_size = a[n - 1].p.size;
            if a[0].p.size * (n as u64) < max_size {
                // Do not merge parts with too big difference in size, since this results in unbalanced merges.
                continue;
            }
            let out_size = get_parts_size(a);
            if out_size > max_out_bytes {
                // There is no need in verifying remaining parts with bigger sizes.
                break;
            }
            let m = out_size as f64 / max_size as f64;
            if m < max_m {
                continue;
            }
            max_m = m;
            best = a;
        }
    }

    let min_m = (max_parts_to_merge as f64 / 2.0).max(MIN_MERGE_MULTIPLIER);
    if max_m < min_m {
        // There is no sense in merging parts with too small m, since this leads to high disk write IO.
        return;
    }
    dst.extend_from_slice(best);
}
