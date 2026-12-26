//! `ProcessSearchQuery`: collecting the references to the blocks of the matching series.
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use vm_app_storage::VMStorage;
use vm_promql::searchutil::Deadline;
use vm_runtime::flag;
use vm_runtime::querytracer::Tracer;
use vm_storage::storage::SearchQuery;
use vm_storage::storage::block_header::MARSHALED_BLOCK_HEADER_SIZE;
use vm_storage::storage::block_ref::{BlockRef, PartRef};
use xxhash_rust::xxh64::xxh64;

use super::results::Results;
use super::tmp_blocks_file::TmpBlocksFile;

flag!(MAX_SAMPLES_PER_QUERY: i64, "search.maxSamplesPerQuery", 1_000_000_000,
    "The maximum number of raw samples a single query can process across all time series. This protects from heavy queries, which select unexpectedly high number of raw samples. See also -search.maxSamplesPerSeries");

/// Checking the deadline reads the clock, which isn't needed for every block.
const BLOCKS_PER_DEADLINE_CHECK: usize = 64;

/// The size of a block reference in the temporary file: the block header and the index of the part.
pub(super) const BLOCK_RECORD_SIZE: usize = MARSHALED_BLOCK_HEADER_SIZE + 4;

/// The parts with the found blocks. Blocks refer to them by index, so a part is referenced once.
#[derive(Default)]
struct Parts {
    parts: Vec<PartRef>,
    last: usize,
}

impl Parts {
    /// Returns the index of `p`. The blocks of a series usually visit the parts in the same order
    /// as the blocks of the previous series, so the search starts from the last part.
    fn index_of(&mut self, p: &PartRef) -> u32 {
        let n = self.parts.len();
        let found = (0..n).map(|i| (self.last + i) % n).find(|&i| Arc::ptr_eq(&self.parts[i], p));
        self.last = found.unwrap_or_else(|| {
            self.parts.push(Arc::clone(p));
            n
        });
        self.last as u32
    }
}

/// A run of adjacent blocks with the same metric id. It ends where the next one starts.
pub(super) struct Segment {
    pub(super) name_start: usize,
    pub(super) first_block: usize,
    /// The next segment of the same series; 0 if there is none.
    pub(super) next: u32,
}

/// The found series in the order of loading, which is important for sequential data reading.
#[derive(Default)]
pub(super) struct FoundSeries {
    pub(super) segments: Vec<Segment>,
    /// The first segments of the series. It is `None` if every segment is a series.
    pub(super) heads: Option<Vec<u32>>,
    /// The marshaled metric names of all the segments.
    pub(super) names: Vec<u8>,
    pub(super) blocks: usize,
    pub(super) samples: usize,
}

impl FoundSeries {
    pub(super) fn len(&self) -> usize {
        self.heads.as_ref().map_or(self.segments.len(), Vec::len)
    }

    pub(super) fn name(&self, segment: usize) -> &[u8] {
        let end = self.segments.get(segment + 1).map_or(self.names.len(), |s| s.name_start);
        &self.names[self.segments[segment].name_start..end]
    }

    /// Links the segments with the same name. They exist if the series was registered several
    /// times, for example in different partitions, with different metric ids.
    fn link_segments(&mut self) {
        let mut hashes: Vec<(u64, u32)> =
            (0..self.segments.len()).map(|i| (xxh64(self.name(i), 0), i as u32)).collect();
        hashes.sort_unstable();
        let mut is_tail = Vec::new();
        for group in hashes.chunk_by(|a, b| a.0 == b.0).filter(|group| group.len() > 1) {
            is_tail.resize(self.segments.len(), false);
            for (i, &(_, segment)) in group.iter().enumerate() {
                let name = self.name(segment as usize);
                // The closest preceding segment with the same name is the current end of the list.
                let prev = group[..i].iter().rev().find(|&&(_, prev)| self.name(prev as usize) == name);
                if let Some(&(_, prev)) = prev {
                    self.segments[prev as usize].next = segment;
                    is_tail[segment as usize] = true;
                }
            }
        }
        if is_tail.contains(&true) {
            self.heads = Some((0..is_tail.len()).filter(|&i| !is_tail[i]).map(|i| i as u32).collect());
        }
    }
}

/// Collects the blocks of a search.
struct Collector {
    found: FoundSeries,
    parts: Parts,
    tbf: TmpBlocksFile,
    metric_id: Option<u64>,
    record: Vec<u8>,
}

impl Collector {
    fn add(&mut self, metric_name: &[u8], br: &BlockRef) -> Result<()> {
        let found = &mut self.found;
        found.blocks += 1;
        // Take into account all the samples in the block, since CPU time is spent on unpacking all
        // of them, even if only a few samples are left then because of the time range.
        found.samples += br.rows_count();
        let max_samples = *MAX_SAMPLES_PER_QUERY.get();
        if max_samples > 0 && found.samples as u64 > max_samples as u64 {
            bail!(
                "cannot select more than -search.maxSamplesPerQuery={max_samples} samples; possible solutions: increase the -search.maxSamplesPerQuery; reduce time range for the query; use more specific label filters in order to select fewer series"
            );
        }
        let metric_id = br.header().tsid.metric_id;
        if self.metric_id != Some(metric_id) {
            self.metric_id = Some(metric_id);
            found.segments.push(Segment { name_start: found.names.len(), first_block: found.blocks - 1, next: 0 });
            found.names.extend_from_slice(metric_name);
        }
        self.record.clear();
        br.marshal(&mut self.record);
        self.record.extend_from_slice(&self.parts.index_of(br.part_ref()).to_ne_bytes());
        self.tbf
            .write(&self.record)
            .with_context(|| format!("cannot write {} bytes to temporary file", self.record.len()))
    }
}

/// Searches for the series matching `sq`. The data isn't read until [`Results::run_parallel`].
pub(super) fn process_search_query(
    vms: &Arc<VMStorage>,
    qt: &Tracer,
    sq: &SearchQuery,
    deadline: &Deadline,
) -> Result<Results> {
    let qt = qt.new_child(format_args!("fetch matching series: {sq}"));
    let result = search(vms, &qt, sq, deadline);
    qt.done();
    result
}

fn search(vms: &Arc<VMStorage>, qt: &Tracer, sq: &SearchQuery, deadline: &Deadline) -> Result<Results> {
    super::check_deadline(deadline)?;
    let ctx = || deadline.err().map_or(Ok(()), Err);
    let mut sr = vms.get_search(&ctx, qt, sq)?;
    let mut c = Collector {
        found: FoundSeries { segments: Vec::with_capacity(sr.series_count()), ..FoundSeries::default() },
        parts: Parts::default(),
        tbf: TmpBlocksFile::new(),
        metric_id: None,
        record: Vec::with_capacity(BLOCK_RECORD_SIZE),
    };
    loop {
        match sr.next_metric_block(&ctx) {
            Ok(true) => {}
            Ok(false) => break,
            Err(e) => {
                return Err(match deadline.err() {
                    Some(e) => e.context("context error during the query"),
                    None => e.context(format!("search error after reading {} data blocks", c.found.blocks)),
                });
            }
        }
        if c.found.blocks.is_multiple_of(BLOCKS_PER_DEADLINE_CHECK)
            && let Some(e) = deadline.err()
        {
            let block = c.found.blocks + 1;
            return Err(e.context(format!("context error while fetching data block #{block} from storage")));
        }
        c.add(sr.metric_name(), sr.block_ref().context("BUG: missing block")?)?;
    }
    c.tbf.finalize().context("cannot finalize temporary file")?;
    let mut found = c.found;
    found.link_segments();
    qt.printf(format_args!(
        "fetch unique series={}, blocks={}, samples={}, bytes={}",
        found.len(),
        found.blocks,
        found.samples,
        c.tbf.len()
    ));
    Ok(Results {
        tr: sq.time_range(),
        found,
        tbf: c.tbf,
        parts: c.parts.parts,
        deadline: deadline.clone(),
        _hold: sr.into_hold(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_segments_with_the_same_name() {
        let found = |names: &[&str]| {
            let mut found = FoundSeries::default();
            for (i, name) in names.iter().enumerate() {
                found.segments.push(Segment { name_start: found.names.len(), first_block: i, next: 0 });
                found.names.extend_from_slice(name.as_bytes());
            }
            found.link_segments();
            found
        };
        let nexts = |found: &FoundSeries| found.segments.iter().map(|s| s.next).collect::<Vec<_>>();

        let f = found(&["a", "b", "c"]);
        assert_eq!((f.len(), &f.heads, nexts(&f)), (3, &None, vec![0, 0, 0]));
        assert_eq!((f.name(0), f.name(2)), (&b"a"[..], &b"c"[..]));

        let f = found(&["a", "bb", "a", "c", "bb", "a"]);
        assert_eq!((f.len(), &f.heads, nexts(&f)), (3, &Some(vec![0, 1, 3]), vec![2, 4, 5, 0, 0, 0]));
        assert_eq!(found(&[]).len(), 0);
    }
}
