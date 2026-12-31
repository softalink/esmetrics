//! `packedTimeseries.Unpack`: decoding the blocks of a series into the buffers of a worker.
use anyhow::{Context, Result, bail, ensure};
use esm_encoding::{decimal, encoding};
use esm_promql::product::Tenant as SeriesTenant;
use esm_promql::promql::Series;
use esm_promql::storage::{MetricName, Tag};
use esm_runtime::flag;
use esm_storage::storage::block_header::BlockHeader;
use esm_storage::storage::dedup::get_dedup_interval;
use esm_storage::storage::index_key::unmarshal_tag_value;
use esm_storage::storage::time::TimeRange;
use esm_storage::tenant::Tenant;
use esm_util::pool::Pool;

use super::decode_timestamps::decode_timestamps;
use super::errors::LimitExceededError;
use super::search::Results;
use super::series_update::merge_result;
use super::shard::split_block;
use super::sort_blocks::{MergeBuffers, merge_sort_blocks};
use super::tenant_filters::{ACCOUNT_ID_LABEL, PROJECT_ID_LABEL};

flag!(MAX_SAMPLES_PER_SERIES: i64, "search.maxSamplesPerSeries", 30_000_000,
    "The maximum number of raw samples a single query can scan per each time series. See also -search.maxSamplesPerQuery");

/// The timestamps of the last block. Series of the same scrape target often have the same ones.
#[derive(Default)]
struct LastTimestamps {
    /// The compressed timestamps and the header which they were decoded with.
    data: Vec<u8>,
    bh: BlockHeader,
    timestamps: Vec<i64>,
    /// Unset if decoding has failed.
    is_valid: bool,
}

impl LastTimestamps {
    fn get(&mut self, bh: &BlockHeader, data: &[u8]) -> Result<&[i64]> {
        // Everything which decoding of the timestamps depends on.
        let key = |bh: &BlockHeader| {
            (bh.rows_count, bh.timestamps_marshal_type, bh.precision_bits, bh.min_timestamp, bh.max_timestamp)
        };
        if !self.is_valid || key(&self.bh) != key(bh) || self.data != data {
            self.is_valid = false;
            decode_timestamps(&mut self.timestamps, data, bh)?;
            self.data.clear();
            self.data.extend_from_slice(data);
            self.bh = *bh;
            self.is_valid = true;
        }
        Ok(&self.timestamps)
    }
}

/// The buffers of a worker. They hold a single series.
#[derive(Default)]
pub(super) struct Buffers {
    pub(super) series: Series,
    /// The samples of an update of the series.
    update: Series,
    /// The positions in `series` where its blocks start.
    block_starts: Vec<usize>,
    /// The marshaled block.
    data: Vec<u8>,
    last_timestamps: LastTimestamps,
    values: Vec<i64>,
    merge: MergeBuffers,
}

/// The buffers of finished workers.
static BUFFERS: Pool<Box<Buffers>> = Pool::new(64);

/// Bigger buffers aren't kept.
const MAX_POOLED_SAMPLES: usize = 128 * 1024;

impl Buffers {
    pub(super) fn get() -> Box<Self> {
        BUFFERS.get_or(Box::<Self>::default)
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

    /// Appends the samples of the block on the time range and returns the number of the other ones.
    fn append_block(&mut self, block: &[u8], tr: TimeRange) -> Result<usize> {
        let (bh, timestamps_data, values_data) = split_block(block)?;
        let rows_count = bh.rows_count as usize;
        let timestamps = self.last_timestamps.get(&bh, timestamps_data)?;
        ensure!(timestamps.len() == rows_count, "unexpected number of timestamps; got {}", timestamps.len());
        let start = timestamps.partition_point(|&ts| ts < tr.min_timestamp);
        let end = start + timestamps[start..].partition_point(|&ts| ts <= tr.max_timestamp);

        if self.values.len() < rows_count {
            self.values.resize(rows_count, 0);
        }
        let values = &mut self.values[..rows_count];
        encoding::unmarshal_values_to(values, values_data, bh.values_marshal_type, bh.first_value)?;
        self.series.timestamps.extend_from_slice(&timestamps[start..end]);
        decimal::append_decimal_to_float(&mut self.series.values, &values[start..end], bh.scale);
        Ok(rows_count - (end - start))
    }
}

impl Results {
    /// Unpacks the series `i` to `b.series` and returns the number of samples outside the time range.
    pub(super) fn unpack(&self, i: usize, b: &mut Buffers) -> Result<usize> {
        let found = &self.found;
        let head = found.heads.as_ref().map_or(i, |heads| heads[i] as usize);
        let name = found.name(head);
        unmarshal_series_name(&mut b.series.metric_name, name, self.is_multi_tenant)
            .with_context(|| format!("cannot unmarshal metricName {:?}", String::from_utf8_lossy(name)))?;
        let mut rows_skipped = self.unpack_segments(found.linked_segments(head), b)?;
        if let Some(updates) = &found.updates
            && !b.series.timestamps.is_empty()
        {
            for revision in updates.find(name) {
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
        let max_samples = usize::try_from(*MAX_SAMPLES_PER_SERIES.get()).unwrap_or(0);
        let mut are_ordered = true;
        let mut rows_skipped = 0;
        let mut data = std::mem::take(&mut b.data);
        for segment in segments {
            for &addr in &self.blocks[self.found.segment_blocks(segment)] {
                if let Some(e) = self.deadline.err() {
                    return Err(e);
                }
                let block = self.files[addr.shard as usize].must_read_at(&mut data, addr);
                let start = b.series.timestamps.len();
                rows_skipped +=
                    b.append_block(block, self.tr).context("cannot unmarshal block").context("cannot unpack block")?;
                let timestamps = &b.series.timestamps;
                if max_samples > 0 && timestamps.len() > max_samples {
                    bail!(LimitExceededError(format!(
                        "cannot process more than {max_samples} samples per series; either increase -search.maxSamplesPerSeries or reduce time range for the query"
                    )));
                }
                if timestamps.len() > start {
                    are_ordered &= start == 0 || timestamps[start - 1] < timestamps[start];
                    b.block_starts.push(start);
                }
            }
        }
        b.data = data;
        merge_sort_blocks(&mut b.series, &b.block_starts, are_ordered, &mut b.merge, get_dedup_interval());
        Ok(rows_skipped)
    }
}

/// Splits a marshaled metric name received from a storage node into the tenant and the rest.
pub(super) fn split_tenant(name: &[u8]) -> Result<(Tenant, &[u8])> {
    Tenant::split_name(name).context("cannot unmarshal AccountID and ProjectID")
}

/// Unmarshals the name of a series with its tenant, which becomes labels in the results of multi-tenant queries.
fn unmarshal_series_name(mn: &mut MetricName, src: &[u8], is_multi_tenant: bool) -> Result<()> {
    let (tenant, name) = split_tenant(src)?;
    unmarshal_metric_name(mn, name)?;
    let (account_id, project_id) = tenant.ids();
    if is_multi_tenant {
        // As in Go, the labels are duplicated if the series has the same ones already.
        mn.add_tag(ACCOUNT_ID_LABEL, account_id.to_string());
        mn.add_tag(PROJECT_ID_LABEL, project_id.to_string());
    } else {
        mn.tenant = SeriesTenant { account_id, project_id };
    }
    Ok(())
}

/// `MetricName.Unmarshal` for a name without the tenant, see [`split_tenant`]. The memory of the previous name is reused.
pub(crate) fn unmarshal_metric_name(mn: &mut MetricName, src: &[u8]) -> Result<()> {
    mn.tenant = SeriesTenant::default();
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

#[cfg(test)]
#[path = "unpack_tests.rs"]
mod tests;
