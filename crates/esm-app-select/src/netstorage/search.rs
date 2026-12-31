//! `ProcessSearchQuery`: collecting the references to the blocks of the matching series.
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use esm_app_storage::{StorageHold, VMStorage};
use esm_promql::searchutil::Deadline;
use esm_runtime::flag;
use esm_runtime::querytracer::Tracer;
use esm_storage::storage::SearchQuery;
use esm_storage::storage::block_header::MARSHALED_BLOCK_HEADER_SIZE;
use esm_storage::storage::block_ref::{BlockRef, PartRef};
use esm_storage::storage::time::TimeRange;

use super::found_series::{FoundSeries, Segment};
use super::series_update::SeriesUpdates;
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

/// The result of a search. Dropping it releases the storage.
pub struct Results {
    pub(super) tr: TimeRange,
    pub(super) found: FoundSeries,
    pub(super) tbf: TmpBlocksFile,
    pub(super) parts: Vec<PartRef>,
    pub(super) deadline: Deadline,
    // It must be dropped after `parts`, since the storage cannot be closed while they are in use.
    pub(super) _hold: StorageHold,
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
            if let Some(updates) = &mut found.updates {
                updates.try_add(metric_name, found.segments.len() - 1)?;
            }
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
///
/// Series with the label `merge_label`, unless it is empty, are updates of the series without it.
pub(super) fn process_search_query(
    vms: &Arc<VMStorage>,
    qt: &Tracer,
    sq: &SearchQuery,
    deadline: &Deadline,
    merge_label: &str,
) -> Result<Results> {
    let qt = qt.new_child(format_args!("fetch matching series: {sq}"));
    let result = search(vms, &qt, sq, deadline, merge_label);
    qt.done();
    result
}

fn search(
    vms: &Arc<VMStorage>,
    qt: &Tracer,
    sq: &SearchQuery,
    deadline: &Deadline,
    merge_label: &str,
) -> Result<Results> {
    super::check_deadline(deadline)?;
    let ctx = || deadline.err().map_or(Ok(()), Err);
    let mut sr = vms.get_search(&ctx, qt, sq)?;
    let mut c = Collector {
        found: FoundSeries {
            segments: Vec::with_capacity(sr.series_count()),
            updates: SeriesUpdates::new(merge_label),
            ..FoundSeries::default()
        },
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
