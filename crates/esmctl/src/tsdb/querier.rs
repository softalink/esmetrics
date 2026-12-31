//! `tsdb/querier`: selects the series of a block.

// Copyright The Prometheus Authors
// Licensed under the Apache License, Version 2.0, see LICENSE.
// Translated from Go to Rust and modified.

use anyhow::{Context, Result};

use super::block::Block;
use super::chunkenc::ValueType;
use super::chunks::ChunkMeta;
use super::index::Labels;
use super::matcher::RegexpMatcher;
use super::tombstones::{Interval, add_interval};
use super::ulid::Ulid;

/// The series of a block which match a selector.
pub struct SeriesSet<'a> {
    block: &'a Block,
    refs: std::vec::IntoIter<u32>,
    range: Interval,
}

/// A series with the chunks in the selected time range.
pub struct Series<'a> {
    block: &'a Block,
    pub labels: Labels,
    chunks: Vec<ChunkMeta>,
    /// The time ranges of these chunks which must be skipped.
    excluded: Vec<Interval>,
}

impl Block {
    /// Selects the series with samples between `min_time` and `max_time`, which are both included.
    pub fn select(&self, min_time: i64, max_time: i64, m: &RegexpMatcher) -> Result<SeriesSet<'_>> {
        let refs = self.index.select(m)?.into_iter();
        Ok(SeriesSet { block: self, refs, range: Interval { min: min_time, max: max_time } })
    }
}

impl<'a> SeriesSet<'a> {
    /// Returns `None` if there are no samples in the time range.
    fn read_series(&self, series: u32) -> Result<Option<Series<'a>>> {
        let entry = self.block.index.series(series);
        let entry = entry
            .with_context(|| format!("block: {}", self.block.meta().ulid))
            .with_context(|| format!("get series {series}"))?;
        let mut excluded = self.block.tombstones.get(&u64::from(series)).cloned().unwrap_or_default();
        let mut chunks = entry.chunks;
        chunks.retain(|c| c.range().overlaps(self.range) && !c.range().is_subrange(&excluded));
        if chunks.is_empty() {
            return Ok(None);
        }
        let Interval { min, max } = self.range;
        if chunks.iter().any(|c| c.min_time < min) {
            add_interval(&mut excluded, Interval { min: i64::MIN, max: min.saturating_sub(1) });
        }
        if chunks.iter().any(|c| c.max_time > max) {
            add_interval(&mut excluded, Interval { min: max.saturating_add(1), max: i64::MAX });
        }
        Ok(Some(Series { block: self.block, labels: entry.labels, chunks, excluded }))
    }
}

impl<'a> Iterator for SeriesSet<'a> {
    type Item = Result<Series<'a>>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            let series = self.refs.next()?;
            if let Some(result) = self.read_series(series).transpose() {
                return Some(result);
            }
        }
    }
}

impl Series<'_> {
    /// Reads the timestamps and the values of all the float samples. Histograms are skipped.
    ///
    /// Any chunk which can't be decoded is an error, while Go reports errors in the middle of a chunk only for the last
    /// one, and silently drops the samples which follow in the others.
    pub fn floats(&self) -> Result<(Vec<i64>, Vec<f64>)> {
        let (mut timestamps, mut values) = (Vec::new(), Vec::new());
        for &meta in &self.chunks {
            let mut it = self.block.chunks.chunk(meta).with_context(|| {
                // Go forgets to set the id of the block here.
                format!("cannot populate chunk {} from block {}", meta.reference, Ulid::default())
            })?;
            let excluded: Vec<Interval> = self.excluded.iter().copied().filter(|i| i.overlaps(meta.range())).collect();
            while let Some(value_type) = it.next()? {
                let t = it.timestamp();
                if value_type == ValueType::Float && !excluded.iter().any(|i| i.contains(t)) {
                    timestamps.push(t);
                    values.push(it.value());
                }
            }
        }
        Ok((timestamps, values))
    }
}
