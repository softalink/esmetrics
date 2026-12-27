//! `app/vmctl/thanos`: reads snapshots of Thanos blocks, including downsampled ones.
mod aggr_chunk;
mod block_meta;
mod block_reader;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Context, Result};

pub use aggr_chunk::AggrType;
pub use block_meta::{RESOLUTION_RAW, ResolutionLevel};
pub use block_reader::BlockInfo;

use crate::stdlog;
use crate::tsdb::{RegexpMatcher, Series};
use crate::vmctlutil::{Stats, parse_time_filters};

/// The parameters for reading Thanos snapshots.
#[derive(Clone, Debug, Default)]
pub struct Config {
    pub snapshot: String,
    pub time_min: String,
    pub time_max: String,
    pub label: String,
    pub label_value: String,
}

/// Reads the blocks of a snapshot.
pub struct Client {
    snapshot_path: PathBuf,
    filter: Filter,
    stats_printed: AtomicBool,
}

struct Filter {
    min: i64,
    max: i64,
    label: String,
    label_value: String,
}

impl Filter {
    /// Unlike the filter of Prometheus snapshots, this one ignores a missing start.
    fn in_range(&self, min: i64, max: i64) -> bool {
        let filter_min = if self.min == 0 { min } else { self.min };
        let filter_max = if self.max == 0 { max } else { self.max };
        min <= filter_max && filter_min <= max
    }
}

impl Client {
    pub fn new(cfg: Config) -> Result<Client> {
        let (min, max) = parse_time_filters(&cfg.time_min, &cfg.time_max).context("failed to parse time in filter")?;
        Ok(Client {
            snapshot_path: cfg.snapshot.into(),
            filter: Filter { min, max, label: cfg.label, label_value: cfg.label_value },
            stats_printed: AtomicBool::new(false),
        })
    }

    /// Opens the blocks in the time range. Downsampled ones will return the samples of `aggr_type`.
    pub fn explore(&self, aggr_type: Option<AggrType>) -> Result<Vec<BlockInfo>> {
        let blocks = block_reader::open_blocks(&self.snapshot_path, aggr_type).context("failed to open blocks")?;
        let f = &self.filter;
        let mut s = Stats {
            prefix: "Thanos",
            filtered: f.min != 0 || f.max != 0 || !f.label.is_empty(),
            blocks: blocks.len(),
            ..Stats::default()
        };
        let mut blocks_to_import = Vec::new();
        for b in blocks {
            let meta = b.block.meta();
            if s.min_time == 0 || meta.min_time < s.min_time {
                s.min_time = meta.min_time;
            }
            if s.max_time == 0 || meta.max_time > s.max_time {
                s.max_time = meta.max_time;
            }
            if !f.in_range(meta.min_time, meta.max_time) {
                s.skipped_blocks += 1;
                continue;
            }
            s.samples = s.samples.wrapping_add(meta.stats.num_samples);
            s.series = s.series.wrapping_add(meta.stats.num_series);
            blocks_to_import.push(b);
        }
        if !self.stats_printed.swap(true, Ordering::Relaxed) {
            stdlog::println(&s.to_string());
        }
        Ok(blocks_to_import)
    }

    /// Selects the series of the block according to the filters.
    pub fn read<'a>(&self, b: &'a BlockInfo) -> Result<impl Iterator<Item = Result<Series<'a>>> + use<'a>> {
        let (meta, f) = (b.block.meta(), &self.filter);
        let min = if f.min != 0 { f.min } else { meta.min_time };
        let max = if f.max != 0 { f.max } else { meta.max_time };
        b.block.select(min, max, &RegexpMatcher::new(&f.label, &f.label_value)?)
    }
}
