//! `tmpBlocksFileWrapperShard`: the blocks received from a storage node.
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Context, Result, anyhow, ensure};
use esm_encoding::encoding::unmarshal_bytes;
use esm_runtime::flag;
use esm_storage::storage::block_header::BlockHeader;
use esm_util::atomicutil::CachePadded;

use super::calls::BlockHandler;
use super::errors::{LimitExceededError, TmpBlocksFileError};
use super::found_series::{FoundSeries, Segment};
use super::series_update::{SeriesUpdates, Update};
use super::tmp_blocks_file::TmpBlocksFile;

flag!(MAX_SAMPLES_PER_QUERY: i64, "search.maxSamplesPerQuery", 1_000_000_000,
    "The maximum number of raw samples a single query can process across all time series. This protects from heavy queries, which select unexpectedly high number of raw samples. See also -search.maxSamplesPerSeries");

/// The parts of a marshaled `MetricBlock`.
pub(super) struct RawBlock<'a> {
    /// The marshaled metric name, which starts with the tenant.
    pub(super) metric_name: &'a [u8],
    /// The marshaled block.
    pub(super) block: &'a [u8],
    pub(super) rows_count: usize,
}

/// Splits a marshaled block into the header, the timestamps and the values, which are still compressed.
pub(super) fn split_block(block: &[u8]) -> Result<(BlockHeader, &[u8], &[u8])> {
    let (bh, tail) = BlockHeader::unmarshal(block).context("cannot unmarshal blockHeader")?;
    let (timestamps, n) = unmarshal_bytes(tail).ok_or_else(|| anyhow!("cannot unmarshal timestampsData"))?;
    let (values, m) = unmarshal_bytes(&tail[n..]).ok_or_else(|| anyhow!("cannot unmarshal valuesData"))?;
    let tail_len = tail.len() - n - m;
    ensure!(tail_len == 0, "non-empty tail after unmarshaling MetricBlock: (len={tail_len})");
    // Marshaling a block with a wrong header panics, which must not be caused by a broken node.
    ensure!(
        bh.timestamps_block_size as usize == timestamps.len(),
        "invalid TimestampsBlockSize; got {}; expecting {}",
        bh.timestamps_block_size,
        timestamps.len()
    );
    ensure!(
        bh.values_block_size as usize == values.len(),
        "invalid ValuesBlockSize; got {}; expecting {}",
        bh.values_block_size,
        values.len()
    );
    ensure!(bh.rows_count > 0, "RowsCount must be greater than 0");
    Ok((bh, timestamps, values))
}

impl<'a> RawBlock<'a> {
    pub(super) fn parse(raw: &'a [u8]) -> Result<Self> {
        let parse = || -> Result<Self> {
            let (metric_name, n) = unmarshal_bytes(raw).ok_or_else(|| anyhow!("cannot unmarshal MetricName"))?;
            let block = &raw[n..];
            let (bh, ..) = split_block(block)?;
            Ok(Self { metric_name, block, rows_count: bh.rows_count as usize })
        };
        parse().with_context(|| format!("cannot unmarshal MetricBlock from {} bytes", raw.len()))
    }
}

/// The place of a block in the temporary file of its shard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct BlockAddr {
    pub(super) offset: u64,
    pub(super) size: u32,
    pub(super) shard: u32,
}

/// The temporary file of a shard. It is unusable after the first failed write, since such a write may be partial.
pub(super) struct BlocksFile {
    tbf: TmpBlocksFile,
    err: Option<Arc<anyhow::Error>>,
}

/// A copy of the error for every caller.
fn shared_error(err: &Arc<anyhow::Error>) -> anyhow::Error {
    anyhow!("{err:#}").context(TmpBlocksFileError)
}

impl BlocksFile {
    pub(super) fn new() -> Self {
        Self { tbf: TmpBlocksFile::new(), err: None }
    }

    /// Appends a block. The error is a [`TmpBlocksFileError`].
    pub(super) fn write(&mut self, block: &[u8], shard: u32) -> Result<BlockAddr> {
        if let Some(err) = &self.err {
            return Err(shared_error(err));
        }
        let addr = BlockAddr { offset: self.tbf.len(), size: block.len() as u32, shard };
        match self.tbf.write(block) {
            Ok(()) => Ok(addr),
            Err(err) => Err(shared_error(self.err.insert(Arc::new(err)))),
        }
    }

    /// Prepares the file for reading.
    pub(super) fn finalize(&mut self) -> Result<()> {
        if let Some(err) = &self.err {
            return Err(shared_error(err));
        }
        self.tbf.finalize().map_err(|err| shared_error(self.err.insert(Arc::new(err))))
    }

    pub(super) fn len(&self) -> u64 {
        self.tbf.len()
    }

    /// Returns the marshaled block. `buf` holds it if it is read from the disk.
    pub(super) fn must_read_at<'a>(&'a self, buf: &'a mut Vec<u8>, addr: BlockAddr) -> &'a [u8] {
        self.tbf.must_read_at(buf, addr.offset, addr.size as usize)
    }
}

/// The number of the samples received from every node.
pub(super) struct SampleCounters(Vec<CachePadded<AtomicU64>>);

impl SampleCounters {
    pub(super) fn new(nodes: usize) -> Self {
        Self((0..nodes).map(|_| CachePadded::default()).collect())
    }

    fn total(&self) -> u64 {
        self.0.iter().map(|n| n.0.load(Ordering::Relaxed)).fold(0, u64::saturating_add)
    }
}

/// The blocks received from a node.
pub(super) struct Shard {
    id: usize,
    pub(super) found: FoundSeries,
    pub(super) blocks: Vec<BlockAddr>,
    pub(super) file: BlocksFile,
    counters: Arc<SampleCounters>,
    /// The number of segments, blocks and samples before the running request.
    before_request: (usize, usize, usize),
}

impl Shard {
    pub(super) fn new(id: usize, counters: Arc<SampleCounters>, merge_label: &str) -> Self {
        Self {
            id,
            found: FoundSeries { updates: SeriesUpdates::new(merge_label), ..FoundSeries::default() },
            blocks: Vec::new(),
            file: BlocksFile::new(),
            counters,
            before_request: (0, 0, 0),
        }
    }

    /// Must be called before every request to the node, unless it is a repetition of the failed one.
    pub(super) fn start_request(&mut self) {
        self.before_request = (self.found.segments.len(), self.blocks.len(), self.found.samples);
    }

    fn count_samples(&mut self, n: usize) -> Result<()> {
        // Take into account all the samples in the block, since CPU time is spent on unpacking all of them, even if only a few samples
        // are left then because of the time range.
        self.found.samples += n;
        let samples = self.found.samples as u64;
        self.counters.0[self.id].0.store(samples, Ordering::Relaxed);
        let max_samples = u64::try_from(*MAX_SAMPLES_PER_QUERY.get()).unwrap_or(0);
        // The counters of other nodes are read only if the limit may be reached.
        let share = max_samples / self.counters.0.len() as u64;
        if max_samples > 0 && samples > share && self.counters.total() > max_samples {
            return Err(LimitExceededError(format!(
                "cannot select more than -search.maxSamplesPerQuery={max_samples} samples; possible solutions: \
                 increase the -search.maxSamplesPerQuery; reduce time range for the query; \
                 use more specific label filters in order to select fewer series"
            ))
            .into());
        }
        Ok(())
    }
}

impl BlockHandler for Shard {
    /// Forgets the blocks of the failed attempt. Otherwise, their samples would be returned twice.
    fn restart(&mut self) {
        let (segments, blocks, samples) = self.before_request;
        if let Some(s) = self.found.segments.get(segments) {
            self.found.names.truncate(s.name_start);
        }
        self.found.segments.truncate(segments);
        if let Some(updates) = &mut self.found.updates {
            updates.truncate(segments);
        }
        self.blocks.truncate(blocks);
        self.found.blocks = blocks;
        self.found.samples = samples;
    }

    fn process(&mut self, raw: &[u8]) -> Result<()> {
        let RawBlock { metric_name, block, rows_count } = RawBlock::parse(raw)?;
        self.count_samples(rows_count)?;
        let addr = self.file.write(block, self.id as u32)?;
        let found = &mut self.found;
        // The blocks of a series are usually adjacent.
        let is_new = match found.segments.len() {
            0 => true,
            n => n == self.before_request.0 || found.name(n - 1) != metric_name,
        };
        if is_new {
            let (name_start, first_block) = (found.names.len(), self.blocks.len());
            found.segments.push(Segment { name_start, first_block, next: 0 });
            found.names.extend_from_slice(metric_name);
            if let Some(updates) = &mut found.updates {
                updates.try_add(metric_name, found.segments.len() - 1).context(TmpBlocksFileError)?;
            }
        }
        self.blocks.push(addr);
        found.blocks = self.blocks.len();
        Ok(())
    }
}

impl SeriesUpdates {
    /// Forgets the updates starting with the given segment.
    fn truncate(&mut self, segments: usize) {
        self.updates.truncate(self.updates.partition_point(|u| (u.segment as usize) < segments));
        self.names.truncate(self.updates.last().map_or(0, |u| u.name.end));
    }

    /// Adds the updates of another node, whose segments follow the first `segments` ones.
    fn append(&mut self, src: Self, segments: usize) {
        let names = self.names.len();
        self.names.extend_from_slice(&src.names);
        self.updates.extend(src.updates.into_iter().map(|u| Update {
            name: names + u.name.start..names + u.name.end,
            segment: segments as u32 + u.segment,
            ..u
        }));
    }
}

/// Joins the blocks of the nodes. The series follow in the order of loading, which is important for sequential reading of the files.
pub(super) fn merge_shards(shards: Vec<Shard>) -> (FoundSeries, Vec<BlockAddr>, Vec<BlocksFile>) {
    let mut shards = shards.into_iter();
    let Some(Shard { mut found, mut blocks, file, .. }) = shards.next() else { return Default::default() };
    // The ids of the shards are the ones of the nodes, some of which may be missing here.
    blocks.iter_mut().for_each(|addr| addr.shard = 0);
    let mut files = vec![file];
    for shard in shards {
        let (names, first_block) = (found.names.len(), blocks.len());
        if let (Some(updates), Some(src)) = (&mut found.updates, shard.found.updates) {
            updates.append(src, found.segments.len());
        }
        let shift = |s: Segment| Segment {
            name_start: names + s.name_start,
            first_block: first_block + s.first_block,
            next: 0,
        };
        found.segments.extend(shard.found.segments.into_iter().map(shift));
        found.names.extend_from_slice(&shard.found.names);
        found.samples += shard.found.samples;
        blocks.extend(shard.blocks.iter().map(|addr| BlockAddr { shard: files.len() as u32, ..*addr }));
        files.push(shard.file);
    }
    found.blocks = blocks.len();
    found.link_segments();
    (found, blocks, files)
}

#[cfg(test)]
#[path = "shard_tests.rs"]
mod tests;
