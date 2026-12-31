//! `packedTimeseries.Unpack`: decoding the blocks of a series into the buffers of a worker.
use std::ops::Range;

use anyhow::{Context, Result, bail};
use esm_promql::promql::Series;
use esm_promql::storage::{MetricName, Tag};
use esm_runtime::{flag, panicf};
use esm_storage::storage::block_header::MARSHALED_BLOCK_HEADER_SIZE;
use esm_storage::storage::block_ref::{BlockRef, PartRef};
use esm_storage::storage::dedup::get_dedup_interval;
use esm_storage::storage::index_key::unmarshal_tag_value;
use esm_util::pool::Pool;

use super::block_decoder::BlockDecoder;
use super::search::{BLOCK_RECORD_SIZE, Results};
use super::series_update::merge_result;
use super::sort_blocks::{MergeBuffers, merge_sort_blocks};

flag!(MAX_SAMPLES_PER_SERIES: i64, "search.maxSamplesPerSeries", 30_000_000,
    "The maximum number of raw samples a single query can scan per each time series. This option allows limiting memory usage");

/// The number of block references read at once from the temporary file.
const RECORDS_PER_READ: usize = 512;

/// The buffers of a worker. They hold a single series.
#[derive(Default)]
pub(super) struct Buffers {
    pub(super) series: Series,
    /// The samples of an update of the series.
    update: Series,
    decoder: BlockDecoder,
    /// The positions in `series` where its blocks start.
    block_starts: Vec<usize>,
    records: Vec<u8>,
    merge: MergeBuffers,
}

/// The buffers of finished workers. There must be enough of them for the usual number of concurrent
/// queries, since buffers freed by short-living threads fragment the heap.
static BUFFERS: Pool<Box<Buffers>> = Pool::new(64);

/// Bigger buffers aren't kept.
const MAX_POOLED_SAMPLES: usize = 128 * 1024;

impl Buffers {
    pub(super) fn get() -> Box<Self> {
        let mut b = BUFFERS.get_or(Box::<Self>::default);
        b.decoder.forget_timestamps();
        b
    }

    pub(super) fn recycle(self: Box<Self>) {
        let capacity = self.series.timestamps.capacity().max(self.update.timestamps.capacity());
        if capacity.max(self.merge.capacity()) <= MAX_POOLED_SAMPLES {
            BUFFERS.put(self);
        }
    }

    /// Exchanges the samples of the series and the update.
    fn swap_update(&mut self) {
        std::mem::swap(&mut self.series.timestamps, &mut self.update.timestamps);
        std::mem::swap(&mut self.series.values, &mut self.update.values);
    }
}

impl Results {
    /// Unpacks the series `i` to `b.series` and returns the number of samples outside the time range.
    ///
    /// The blocks are decoded right into the series, so nothing is copied unless they overlap.
    pub(super) fn unpack(&self, i: usize, b: &mut Buffers) -> Result<usize> {
        let found = &self.found;
        let head = found.heads.as_ref().map_or(i, |heads| heads[i] as usize);
        let name = found.name(head);
        unmarshal_metric_name(&mut b.series.metric_name, name)
            .with_context(|| format!("cannot unmarshal metricName {:?}", String::from_utf8_lossy(name)))?;
        let mut rows_skipped = self.unpack_segments(found.linked_segments(head), b)?;
        if let Some(updates) = &found.updates
            && !b.series.timestamps.is_empty()
        {
            for revision in updates.find(name) {
                // `unpack_blocks` doesn't check it for the first block.
                if let Some(e) = self.deadline.err() {
                    return Err(e);
                }
                // Unpack the update to `b.series`, then exchange it with the updated series.
                b.swap_update();
                rows_skipped += self.unpack_segments(revision.iter().map(|u| u.segment as usize), b)?;
                b.swap_update();
                merge_result(&mut b.series, &b.update);
            }
        }
        Ok(rows_skipped)
    }

    /// Unpacks the blocks of the segments to the samples of `b.series` and returns the number of samples outside the time range.
    fn unpack_segments(&self, segments: impl Iterator<Item = usize>, b: &mut Buffers) -> Result<usize> {
        b.series.timestamps.clear();
        b.series.values.clear();
        b.block_starts.clear();
        let mut are_ordered = true;
        let mut rows_skipped = 0;
        for segment in segments {
            let Range { mut start, end } = self.found.segment_blocks(segment);
            while start < end {
                let n = (end - start).min(RECORDS_PER_READ);
                let mut buf = std::mem::take(&mut b.records);
                let offset = (start * BLOCK_RECORD_SIZE) as u64;
                let records = self.tbf.must_read_at(&mut buf, offset, n * BLOCK_RECORD_SIZE);
                let result = self.unpack_blocks(records, b, &mut are_ordered);
                b.records = buf;
                rows_skipped += result?;
                start += n;
            }
        }
        merge_sort_blocks(&mut b.series, &b.block_starts, are_ordered, &mut b.merge, get_dedup_interval());
        Ok(rows_skipped)
    }

    /// Appends the samples of the blocks to `b.series`.
    fn unpack_blocks(&self, records: &[u8], b: &mut Buffers, are_ordered: &mut bool) -> Result<usize> {
        let max_samples = usize::try_from(*MAX_SAMPLES_PER_SERIES.get()).unwrap_or(0);
        let Series { timestamps, values, .. } = &mut b.series;
        let mut rows_skipped = 0;
        for (i, record) in records.as_chunks::<BLOCK_RECORD_SIZE>().0.iter().enumerate() {
            // The deadline has just been checked for the first block of the series.
            if i > 0
                && let Some(e) = self.deadline.err()
            {
                return Err(e);
            }
            let (br, part) = self.block_ref(record);
            let start = timestamps.len();
            b.decoder
                .append_rows(&br, part, self.tr, timestamps, values)
                .context("cannot unmarshal block")
                .context("cannot unpack block")?;
            rows_skipped += br.rows_count() - (timestamps.len() - start);
            if max_samples > 0 && timestamps.len() > max_samples {
                bail!(
                    "cannot process more than {max_samples} samples per series; either increase -search.maxSamplesPerSeries or reduce time range for the query"
                );
            }
            if timestamps.len() > start {
                *are_ordered &= start == 0 || timestamps[start - 1] < timestamps[start];
                b.block_starts.push(start);
            }
        }
        Ok(rows_skipped)
    }

    /// Returns the reference with the index of its part.
    fn block_ref(&self, record: &[u8]) -> (BlockRef, usize) {
        let (header, part) = record.split_at(MARSHALED_BLOCK_HEADER_SIZE);
        let part = part.try_into().map_or(usize::MAX, |part| u32::from_ne_bytes(part) as usize);
        let Some(p) = self.parts.get(part) else {
            panicf!("BUG: unexpected part {} out of {}", part, self.parts.len());
        };
        let br = BlockRef::from_marshaled(PartRef::clone(p), header)
            .unwrap_or_else(|e| panicf!("FATAL: cannot initialize BlockRef: {:#}", e));
        (br, part)
    }
}

/// `MetricName.Unmarshal` for the type used by queries. The memory of the previous name is reused.
pub(crate) fn unmarshal_metric_name(mn: &mut MetricName, src: &[u8]) -> Result<()> {
    mn.metric_group.clear();
    let mut src = unmarshal_tag_value(&mut mn.metric_group, src).context("cannot unmarshal MetricGroup")?;
    let mut n = 0;
    while !src.is_empty() {
        if n == mn.tags.len() {
            mn.tags.push(Tag::default());
        }
        let tag = &mut mn.tags[n];
        tag.key.clear();
        tag.value.clear();
        src = unmarshal_tag_value(&mut tag.key, src).context("cannot unmarshal key").context("cannot unmarshal tag")?;
        src = unmarshal_tag_value(&mut tag.value, src)
            .context("cannot unmarshal value")
            .context("cannot unmarshal tag")?;
        n += 1;
    }
    mn.tags.truncate(n);
    Ok(())
}
