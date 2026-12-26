//! The row shape shared by the single-value protocols.
use std::borrow::Cow;

use crate::arena::recycle_vec;
use crate::prompb::Label;
use crate::protoparser::protoparserutil::{Recycle, VecPool};

/// A parsed sample with its metric name and tags.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Row<'r, 'a> {
    pub metric: &'r [u8],
    pub tags: &'r [Label<'a>],
    pub value: f64,
    pub timestamp: i64,
}

#[derive(Clone, Debug)]
pub(crate) struct RowRec<'a> {
    pub metric: Cow<'a, [u8]>,
    pub tags: (u32, u32),
    pub value: f64,
    pub timestamp: i64,
}

/// The rows of one block or request. Tags live in one shared array.
#[derive(Debug, Default)]
pub struct Rows<'a> {
    pub(crate) rows: Vec<RowRec<'a>>,
    pub(crate) tags: Vec<Label<'a>>,
}

impl<'a> Rows<'a> {
    /// Empties the arrays, so they can hold rows of another buffer.
    pub fn recycle<'b>(self) -> Rows<'b> {
        Rows { rows: recycle_vec(self.rows), tags: recycle_vec(self.tags) }
    }

    pub fn clear(&mut self) {
        self.rows.clear();
        self.tags.clear();
    }

    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    pub fn iter(&self) -> impl ExactSizeIterator<Item = Row<'_, 'a>> {
        self.rows.iter().map(|r| Row {
            metric: &r.metric,
            tags: &self.tags[r.tags.0 as usize..r.tags.1 as usize],
            value: r.value,
            timestamp: r.timestamp,
        })
    }

    /// Calls `f` for the timestamp of every row.
    pub fn for_each_timestamp(&mut self, mut f: impl FnMut(&mut i64)) {
        self.rows.iter_mut().for_each(|r| f(&mut r.timestamp));
    }

    /// Adds a row whose tags are `self.tags[tags_start..]`.
    pub(crate) fn push(&mut self, metric: Cow<'a, [u8]>, tags_start: usize, value: f64, timestamp: i64) {
        let tags = (tags_start as u32, self.tags.len() as u32);
        self.rows.push(RowRec { metric, tags, value, timestamp });
    }
}

impl Recycle for Rows<'static> {
    fn recycle(&mut self) -> bool {
        // `Rows::recycle` has already dropped the arrays which grew too big.
        true
    }
}

/// Reusable rows of the line streams.
pub(crate) static ROWS_POOL: VecPool<Rows<'static>> = VecPool::new();

/// Splits `s` into lines, stripping one trailing `\r` from each.
pub(crate) fn lines(s: &[u8]) -> impl Iterator<Item = &[u8]> {
    let mut rest = Some(s.strip_suffix(b"\n").unwrap_or(s));
    std::iter::from_fn(move || {
        let s = rest?;
        let n = find(s, b'\n');
        rest = n.map(|n| &s[n + 1..]);
        let line = &s[..n.unwrap_or(s.len())];
        Some(line.strip_suffix(b"\r").unwrap_or(line))
    })
}

/// The position of the first `c` in `s`.
pub(crate) fn find(s: &[u8], c: u8) -> Option<usize> {
    // SAFETY: the pointer and length describe the live slice `s`.
    let p = unsafe { libc::memchr(s.as_ptr().cast(), i32::from(c), s.len()) };
    (!p.is_null()).then(|| p as usize - s.as_ptr() as usize)
}

/// Fills missing timestamps with `now`, converts seconds to milliseconds and trims.
pub(crate) fn adjust_opentsdb_timestamps(rows: &mut Rows, now: i64, trim_ms: i64, min_trim_ms: i64) {
    const SECOND_MASK: i64 = 0x7FFF_FFFF_0000_0000;
    rows.for_each_timestamp(|ts| {
        if *ts == 0 {
            *ts = now;
        }
        if *ts & SECOND_MASK == 0 {
            *ts = ts.wrapping_mul(1000);
        }
        if trim_ms > min_trim_ms {
            *ts -= *ts % trim_ms;
        }
    });
}

#[cfg(test)]
pub(crate) type OwnedRow = (String, Vec<(String, String)>, f64, i64);

#[cfg(test)]
pub(crate) fn owned_row(metric: &str, tags: &[(&str, &str)], value: f64, timestamp: i64) -> OwnedRow {
    (metric.into(), tags.iter().map(|&(k, v)| (k.into(), v.into())).collect(), value, timestamp)
}

#[cfg(test)]
pub(crate) fn owned_rows(rows: &Rows) -> Vec<OwnedRow> {
    let s = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
    rows.iter()
        .map(|r| {
            let tags = r.tags.iter().map(|t| (s(&t.name), s(&t.value))).collect();
            (s(r.metric), tags, r.value, r.timestamp)
        })
        .collect()
}
