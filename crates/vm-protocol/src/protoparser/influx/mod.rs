//! `lib/protoparser/influx`: the InfluxDB line protocol.
//!
//! Rows borrow the parsed buffer. Well-formed lines without escapes and quotes are parsed in one
//! pass over a SIMD index of the delimiters (`fast`); everything else goes through the port of
//! Go's parser (`slow`), which also produces the error messages.
mod fast;
mod slow;
pub mod stream;

use std::sync::{Arc, LazyLock};

use anyhow::{Context, Result};
use vm_runtime::errorf;
use vm_runtime::metrics::{Counter, get_or_create_counter};

use crate::quote_bytes;

/// An influx tag.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Tag<'a> {
    pub key: &'a [u8],
    pub value: &'a [u8],
}

/// An influx field.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Field<'a> {
    pub key: &'a [u8],
    pub value: f64,
}

/// A parsed row, borrowing from [`Rows`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Row<'r, 'a> {
    pub measurement: &'a [u8],
    pub tags: &'r [Tag<'a>],
    pub fields: &'r [Field<'a>],
    pub timestamp: i64,
}

#[derive(Clone, Copy)]
struct RowRec<'a> {
    measurement: &'a [u8],
    tags_end: u32,
    fields_end: u32,
    timestamp: i64,
}

static INVALID_LINES: LazyLock<Arc<Counter>> =
    LazyLock::new(|| get_or_create_counter("vm_rows_invalid_total{type=\"influx\"}"));
inventory::submit! { vm_runtime::metrics::Init(|| { LazyLock::force(&INVALID_LINES); }) }

/// The rows, tags and fields of one block of lines. Reuse it with [`Rows::recycle`].
#[derive(Default)]
pub struct Rows<'a> {
    rows: Vec<RowRec<'a>>,
    tags: Vec<Tag<'a>>,
    fields: Vec<Field<'a>>,
}

/// Arrays bigger than this many items are not kept for reuse.
const MAX_RETAINED_ITEMS: usize = 256 * 1024;

fn recycle_vec<T, U>(mut v: Vec<T>) -> Vec<U> {
    if v.capacity() > MAX_RETAINED_ITEMS {
        return Vec::new();
    }
    v.clear();
    // The in-place collect of an empty vector keeps its allocation.
    v.into_iter().filter_map(|_| None).collect()
}

impl<'a> Rows<'a> {
    /// Empties the arrays, so they can hold rows of another buffer.
    pub fn recycle<'b>(self) -> Rows<'b> {
        Rows { rows: recycle_vec(self.rows), tags: recycle_vec(self.tags), fields: recycle_vec(self.fields) }
    }

    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    pub fn iter(&self) -> impl ExactSizeIterator<Item = Row<'_, 'a>> {
        let (mut tags_start, mut fields_start) = (0, 0);
        self.rows.iter().map(move |r| {
            let row = Row {
                measurement: r.measurement,
                tags: &self.tags[tags_start..r.tags_end as usize],
                fields: &self.fields[fields_start..r.fields_end as usize],
                timestamp: r.timestamp,
            };
            tags_start = r.tags_end as usize;
            fields_start = r.fields_end as usize;
            row
        })
    }

    /// Calls `f` for the timestamp of every row.
    pub fn for_each_timestamp(&mut self, mut f: impl FnMut(&mut i64)) {
        self.rows.iter_mut().for_each(|r| f(&mut r.timestamp));
    }

    #[inline]
    fn push_row(&mut self, measurement: &'a [u8], timestamp: i64) {
        self.rows.push(RowRec {
            measurement,
            tags_end: self.tags.len() as u32,
            fields_end: self.fields.len() as u32,
            timestamp,
        });
    }

    /// Parses the lines of `s`, replacing the current rows.
    ///
    /// With `skip_invalid_lines` the invalid lines are logged and skipped, and no error is
    /// returned; otherwise the first error is returned. `scratch` holds unescaped names.
    ///
    /// See <https://docs.influxdata.com/influxdb/v1.7/write_protocols/line_protocol_tutorial/>
    pub fn unmarshal(&mut self, s: &'a [u8], scratch: &'a mut Vec<u8>, skip_invalid_lines: bool) -> Result<()> {
        self.rows.clear();
        self.tags.clear();
        self.fields.clear();
        let mut arena = slow::Arena::new(s, scratch);
        let mut scanner = fast::Scanner::new(s);
        let mut pos = 0;
        while pos < s.len() {
            let (tags_len, fields_len) = (self.tags.len(), self.fields.len());
            if let Some(next) = fast::parse_line(&mut scanner, pos, self) {
                pos = next;
                continue;
            }
            self.tags.truncate(tags_len);
            self.fields.truncate(fields_len);
            let end = slow::find(&s[pos..], b'\n').map_or(s.len(), |n| pos + n);
            if let Err(e) = slow::unmarshal_row(self, &s[pos..end], &mut arena) {
                self.tags.truncate(tags_len);
                self.fields.truncate(fields_len);
                if !skip_invalid_lines {
                    return Err(e).with_context(|| format!("incorrect influx line {}", quote_bytes(&s[pos..])));
                }
                errorf!("skipping InfluxDB line {} because of error: {:#}", quote_bytes(&s[pos..end]), e);
                INVALID_LINES.inc();
            }
            pos = end + 1;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
