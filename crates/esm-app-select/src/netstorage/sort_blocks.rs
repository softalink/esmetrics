//! `mergeSortBlocks`: merging the unpacked blocks of a series.
use esm_promql::promql::Series;
use esm_runtime::counter;
use esm_storage::storage::dedup;

counter!(DEDUPS_DURING_SELECT, r#"vm_deduplicated_samples_total{type="select"}"#);

/// The samples of a block which aren't merged yet start at `next_idx`.
#[derive(Clone, Copy)]
struct SortBlock<'a> {
    timestamps: &'a [i64],
    values: &'a [f64],
    next_idx: usize,
}

impl SortBlock<'_> {
    fn next_timestamp(&self) -> i64 {
        self.timestamps[self.next_idx]
    }
}

/// Buffers for the slow path of [`merge_sort_blocks`].
#[derive(Default)]
pub(super) struct MergeBuffers {
    timestamps: Vec<i64>,
    values: Vec<f64>,
}

impl MergeBuffers {
    pub(super) fn capacity(&self) -> usize {
        self.timestamps.capacity()
    }
}

/// Merges the sorted blocks which `series` consists of, and de-duplicates the samples.
///
/// `block_starts` holds the positions of the non-empty blocks. `are_ordered` tells that every block
/// starts later than the previous one ends, so the samples are merged already.
pub(super) fn merge_sort_blocks(
    series: &mut Series,
    block_starts: &[usize],
    are_ordered: bool,
    buffers: &mut MergeBuffers,
    dedup_interval: i64,
) {
    let mut dedup_samples = 0;
    if !are_ordered {
        buffers.timestamps.clear();
        buffers.values.clear();
        dedup_samples = merge_overlapping(series, block_starts, buffers, dedup_interval);
        std::mem::swap(&mut series.timestamps, &mut buffers.timestamps);
        std::mem::swap(&mut series.values, &mut buffers.values);
    }
    if dedup_interval > 0 {
        let len = series.timestamps.len();
        let n = dedup::deduplicate_samples(&mut series.timestamps, &mut series.values, dedup_interval);
        series.timestamps.truncate(n);
        series.values.truncate(n);
        dedup_samples += len - n;
    }
    if dedup_samples > 0 {
        DEDUPS_DURING_SELECT.add(dedup_samples as u64);
    }
}

/// Writes the merged blocks of `src` to `dst` and returns the number of skipped replicated samples.
fn merge_overlapping(src: &Series, block_starts: &[usize], dst: &mut MergeBuffers, dedup_interval: i64) -> usize {
    let ends = block_starts.iter().skip(1).copied().chain([src.timestamps.len()]);
    let mut heap: Vec<SortBlock> = block_starts
        .iter()
        .zip(ends)
        .map(|(&start, end)| SortBlock {
            timestamps: &src.timestamps[start..end],
            values: &src.values[start..end],
            next_idx: 0,
        })
        .collect();
    let mut dedup_samples = 0;
    init_heap(&mut heap);
    while let Some(&top) = heap.first() {
        let start = top.next_idx;
        let Some(next) = next_block(&heap) else {
            dst.timestamps.extend_from_slice(&top.timestamps[start..]);
            dst.values.extend_from_slice(&top.values[start..]);
            break;
        };
        let n = if dedup_interval > 0 { equal_samples_prefix(&top, next) } else { 0 };
        let end = if n > 0 {
            // Skip the samples replicated in the next block.
            dedup_samples += n;
            start + n
        } else {
            // Copy the samples up to the start of the next block.
            let ts_next = next.next_timestamp();
            let end = start + top.timestamps[start..].partition_point(|&ts| ts <= ts_next);
            dst.timestamps.extend_from_slice(&top.timestamps[start..end]);
            dst.values.extend_from_slice(&top.values[start..end]);
            end
        };
        if end < top.timestamps.len() {
            heap[0].next_idx = end;
        } else {
            heap.swap_remove(0);
        }
        sift_down(&mut heap, 0);
    }
    dedup_samples
}

/// Returns the block following the top one.
fn next_block<'a, 'b>(heap: &'a [SortBlock<'b>]) -> Option<&'a SortBlock<'b>> {
    match heap {
        [] | [_] => None,
        [_, a] => Some(a),
        [_, a, b, ..] => Some(if a.next_timestamp() <= b.next_timestamp() { a } else { b }),
    }
}

/// Go's `heap.Init`. The order of samples with equal timestamps depends on the algorithm of the
/// heap, so it must match Go's `container/heap`.
fn init_heap(heap: &mut [SortBlock]) {
    for i in (0..heap.len() / 2).rev() {
        sift_down(heap, i);
    }
}

/// `down` of `container/heap`.
fn sift_down(heap: &mut [SortBlock], mut i: usize) {
    loop {
        let mut child = 2 * i + 1;
        if child >= heap.len() {
            return;
        }
        if child + 1 < heap.len() && heap[child + 1].next_timestamp() < heap[child].next_timestamp() {
            child += 1;
        }
        if heap[child].next_timestamp() >= heap[i].next_timestamp() {
            return;
        }
        heap.swap(i, child);
        i = child;
    }
}

/// The number of the leading samples which are the same in `a` and `b`.
fn equal_samples_prefix(a: &SortBlock, b: &SortBlock) -> usize {
    let samples = |sb: &SortBlock| (sb.next_idx, sb.timestamps.len());
    let ((a_start, a_end), (b_start, b_end)) = (samples(a), samples(b));
    let timestamps = a.timestamps[a_start..a_end].iter().zip(&b.timestamps[b_start..b_end]);
    let n = timestamps.take_while(|(x, y)| x == y).count();
    let values = a.values[a_start..a_start + n].iter().zip(&b.values[b_start..b_start + n]);
    values.take_while(|(x, y)| x.to_bits() == y.to_bits()).count()
}

#[cfg(test)]
#[path = "sort_blocks_tests.rs"]
mod tests;
