//! `app/vmctl/prometheus`: reads the blocks of Prometheus snapshots.
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use tempfile::TempDir;

use crate::esmctlutil::{Stats, parse_time_filters};
use crate::stdlog;
use crate::tsdb::{Block, RegexpMatcher, Series, open_blocks};

/// The params for reading Prometheus snapshots.
#[derive(Clone, Debug, Default)]
pub struct Config {
    /// Path to snapshot directory.
    pub snapshot: String,
    pub temporary_dir: String,
    pub time_min: String,
    pub time_max: String,
    pub label: String,
    pub label_value: String,
}

/// Selects blocks and series.
#[derive(Clone, Debug, Default)]
pub struct Filter {
    /// Unix milliseconds; 0 if not set.
    pub min: i64,
    pub max: i64,
    pub label: String,
    pub label_value: String,
}

impl Filter {
    /// Whether a block may have samples in the time range.
    pub fn in_range(&self, min: i64, max: i64) -> bool {
        // This is as in Go, which probably meant to check the start of the filter.
        let filter_min = if min == 0 { min } else { self.min };
        let filter_max = if self.max == 0 { max } else { self.max };
        min <= filter_max && filter_min <= max
    }

    /// Selects the series of the block.
    pub fn select<'a>(&self, block: &'a Block) -> Result<impl Iterator<Item = Result<Series<'a>>> + use<'a>> {
        let meta = block.meta();
        let min = if self.min != 0 { self.min } else { meta.min_time };
        let max = if self.max != 0 { self.max } else { meta.max_time };
        block.select(min, max, &RegexpMatcher::new(&self.label, &self.label_value)?)
    }
}

/// Reads a snapshot.
pub struct Client {
    dir: PathBuf,
    /// Go creates it for replaying the WAL, which snapshots don't have.
    _sandbox: TempDir,
    filter: Filter,
}

impl Client {
    pub fn new(cfg: Config) -> Result<Client> {
        let open = || -> Result<(PathBuf, TempDir)> {
            let dir = PathBuf::from(&cfg.snapshot);
            std::fs::metadata(&dir).with_context(|| format!("opening the db dir: stat {}", dir.display()))?;
            let root = if cfg.temporary_dir.is_empty() { &dir } else { Path::new(&cfg.temporary_dir) };
            let sandbox = tempfile::Builder::new().prefix("tmp_dbro_sandbox").tempdir_in(root);
            Ok((dir.clone(), sandbox.context("setting up sandbox dir")?))
        };
        let (dir, sandbox) = open().with_context(|| format!("failed to open snapshot {:?}", cfg.snapshot))?;
        let (min, max) = parse_time_filters(&cfg.time_min, &cfg.time_max).context("failed to parse time in filter")?;
        let filter = Filter { min, max, label: cfg.label, label_value: cfg.label_value };
        Ok(Client { dir, _sandbox: sandbox, filter })
    }

    /// Opens the blocks in the time range and prints their stats. This doesn't take into account label filters.
    pub fn explore(&self) -> Result<Vec<Block>> {
        let blocks = open_blocks(&self.dir).context("failed to fetch blocks")?;
        let f = &self.filter;
        let mut s = Stats {
            filtered: f.min != 0 || f.max != 0 || !f.label.is_empty(),
            blocks: blocks.len(),
            ..Stats::default()
        };
        let mut blocks_to_import = Vec::new();
        for block in blocks {
            let meta = block.meta();
            if !f.in_range(meta.min_time, meta.max_time) {
                s.skipped_blocks += 1;
                continue;
            }
            if s.min_time == 0 || meta.min_time < s.min_time {
                s.min_time = meta.min_time;
            }
            if s.max_time == 0 || meta.max_time > s.max_time {
                s.max_time = meta.max_time;
            }
            s.samples = s.samples.wrapping_add(meta.stats.num_samples);
            s.series = s.series.wrapping_add(meta.stats.num_series);
            blocks_to_import.push(block);
        }
        stdlog::println(&s.to_string());
        Ok(blocks_to_import)
    }

    pub fn filter(&self) -> &Filter {
        &self.filter
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn in_range() {
        let f = |filter_min, filter_max, block_min, block_max, expected| {
            let filter = Filter { min: filter_min, max: filter_max, ..Filter::default() };
            assert_eq!(
                filter.in_range(block_min, block_max),
                expected,
                "{filter_min} {filter_max} {block_min} {block_max}"
            );
        };
        f(0, 0, 1, 2, true);
        f(0, 3, 1, 2, true);
        f(0, 3, 4, 5, false);
        f(3, 0, 1, 2, false);
        f(3, 0, 2, 4, true);
        f(3, 10, 1, 2, false);
        f(3, 10, 1, 4, true);
        f(3, 10, 5, 9, true);
        f(3, 10, 9, 12, true);
        f(3, 10, 12, 15, false);
    }
}
