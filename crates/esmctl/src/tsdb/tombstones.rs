//! `tsdb/tombstones`: deleted time ranges of series.

// Copyright The Prometheus Authors
// Licensed under the Apache License, Version 2.0, see LICENSE.
// Translated from Go to Rust and modified.

use std::collections::HashMap;
use std::io::ErrorKind;
use std::path::Path;

use anyhow::{Context, Result, bail};
use esm_backup::crc32c;

use super::decbuf::{Decbuf, invalid_size};

const MAGIC: u32 = 0x0130_BA30;
const FORMAT_V1: u8 = 1;

/// The deleted time ranges by the reference of the series.
pub type Tombstones = HashMap<u64, Vec<Interval>>;

/// A time range which includes both ends.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Interval {
    pub min: i64,
    pub max: i64,
}

impl Interval {
    pub fn contains(&self, t: i64) -> bool {
        (self.min..=self.max).contains(&t)
    }

    /// Whether one of `intervals` covers the interval.
    pub fn is_subrange(&self, intervals: &[Interval]) -> bool {
        intervals.iter().any(|i| i.contains(self.min) && i.contains(self.max))
    }

    pub fn overlaps(&self, other: Interval) -> bool {
        self.min <= other.max && other.min <= self.max
    }
}

/// Adds an interval to the sorted ones, merging those which overlap or touch each other.
pub fn add_interval(intervals: &mut Vec<Interval>, new: Interval) {
    let first = intervals.partition_point(|i| i.max < new.min.saturating_sub(1));
    let last = intervals.partition_point(|i| i.min <= new.max.saturating_add(1)).max(first);
    let merged =
        intervals[first..last].iter().fold(new, |acc, i| Interval { min: acc.min.min(i.min), max: acc.max.max(i.max) });
    intervals.splice(first..last, [merged]);
}

/// Reads the tombstones of the block in `dir`. The file is optional.
pub fn read(dir: &Path) -> Result<Tombstones> {
    let path = dir.join("tombstones");
    let data = match std::fs::read(&path) {
        Ok(data) => data,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Tombstones::new()),
        Err(e) => return Err(e).with_context(|| format!("open {}", path.display())),
    };
    let Some((contents, sum)) = data.split_last_chunk::<4>() else {
        return Err(invalid_size().context("tombstones header"));
    };
    let mut d = Decbuf(contents);
    let magic = d.be32().context("tombstones header")?;
    if magic != MAGIC {
        bail!("invalid magic number {magic:x}");
    }
    let format = d.byte()?;
    // The checksum doesn't include the format.
    if crc32c(d.0) != u32::from_be_bytes(*sum) {
        bail!("checksum did not match");
    }
    if format != FORMAT_V1 {
        bail!("invalid tombstone format {format:x}");
    }
    let mut tombstones = Tombstones::new();
    while !d.is_empty() {
        let (series, min, max) = (d.uvarint()?, d.varint()?, d.varint()?);
        add_interval(tombstones.entry(series).or_default(), Interval { min, max });
    }
    Ok(tombstones)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn intervals(pairs: &[(i64, i64)]) -> Vec<Interval> {
        pairs.iter().map(|&(min, max)| Interval { min, max }).collect()
    }

    /// The expected intervals are those of `Intervals.Add` in Go.
    #[test]
    fn adding_new_intervals() {
        const MIN: i64 = i64::MIN;
        const MAX: i64 = i64::MAX;
        let f = |existing: &[(i64, i64)], (min, max): (i64, i64), expected: &[(i64, i64)]| {
            let mut got = intervals(existing);
            add_interval(&mut got, Interval { min, max });
            assert_eq!(got, intervals(expected));
        };
        f(&[], (1, 2), &[(1, 2)]);
        f(&[(1, 2)], (1, 2), &[(1, 2)]);
        f(&[(1, 4), (6, 6)], (5, 6), &[(1, 6)]);
        f(&[(1, 10), (12, 20), (25, 30)], (21, 25), &[(1, 10), (12, 30)]);
        f(&[(1, 10), (12, 20), (25, 30)], (22, 23), &[(1, 10), (12, 20), (22, 23), (25, 30)]);
        f(&[(1, 2), (3, 5), (7, 7)], (6, 7), &[(1, 2), (3, 7)]);
        f(&[(1, 10), (12, 20), (25, 30)], (18, 23), &[(1, 10), (12, 23), (25, 30)]);
        f(&[(1, 10), (12, 20), (25, 30)], (9, 23), &[(1, 23), (25, 30)]);
        f(&[(1, 10), (12, 20), (25, 30)], (9, 230), &[(1, 230)]);
        f(&[(5, 10), (12, 20), (25, 30)], (1, 4), &[(1, 10), (12, 20), (25, 30)]);
        f(&[(5, 10), (12, 20), (25, 30)], (11, 14), &[(5, 20), (25, 30)]);
        f(&[(5, 10), (12, 20), (25, 30)], (1, 3), &[(1, 3), (5, 10), (12, 20), (25, 30)]);
        f(&[(5, 10), (12, 20), (25, 30)], (35, 40), &[(5, 10), (12, 20), (25, 30), (35, 40)]);
        f(&[(1, 10)], (MIN, 5), &[(MIN, 10)]);
        f(&[(1, 10), (15, 20)], (MIN, 12), &[(MIN, 12), (15, 20)]);
        f(&[(1, 10)], (5, MAX), &[(1, MAX)]);
        // Go panics here.
        f(&[(1, 10), (15, 20)], (12, MAX), &[(1, 10), (12, MAX)]);
    }

    #[test]
    fn reports_corrupted_files() {
        let dir = tempfile::tempdir().unwrap();
        let read = |data: &[u8]| {
            std::fs::write(dir.path().join("tombstones"), data).unwrap();
            super::read(dir.path())
        };
        assert!(super::read(dir.path()).unwrap().is_empty());
        let mut data = vec![0x01, 0x30, 0xBA, 0x30, 1, 5, 2, 8];
        data.extend(crc32c(&data[5..]).to_be_bytes());
        assert_eq!(read(&data).unwrap(), Tombstones::from([(5, intervals(&[(1, 4)]))]));
        for len in 0..data.len() {
            assert!(read(&data[..len]).is_err(), "{len}");
        }
    }
}
