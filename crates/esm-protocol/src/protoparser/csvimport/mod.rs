//! `lib/protoparser/csvimport`: the CSV import format.
mod column_descriptor;
mod scanner;
pub mod stream;

use std::borrow::Cow;
use std::sync::{Arc, LazyLock};

use anyhow::{Context, anyhow};
use esm_runtime::metrics::{Counter, get_or_create_counter};
use esm_runtime::{errorf, panicf};

pub use column_descriptor::{ColumnDescriptor, TimeFormat, parse_column_descriptors};
use scanner::Scanner;

pub use super::rows::{Row, Rows};
use crate::prompb::Label;
use crate::{fastfloat, quote_bytes as q};

static INVALID_LINES: LazyLock<Arc<Counter>> =
    LazyLock::new(|| get_or_create_counter("vm_rows_invalid_total{type=\"csvimport\"}"));
inventory::submit! { esm_runtime::metrics::Init(|| { LazyLock::force(&INVALID_LINES); }) }

impl<'a> Rows<'a> {
    /// Parses CSV lines according to `cds`, replacing the current rows.
    pub fn unmarshal_csv(&mut self, s: &'a [u8], cds: &[ColumnDescriptor]) {
        self.parse_csv(s, cds, false);
    }

    /// Like [`Rows::unmarshal_csv`], skipping the first line if it looks like a header.
    pub fn unmarshal_csv_detect_header(&mut self, s: &'a [u8], cds: &[ColumnDescriptor]) {
        self.parse_csv(s, cds, true);
    }

    fn parse_csv(&mut self, s: &'a [u8], cds: &[ColumnDescriptor], mut skip_header: bool) {
        self.clear();
        let mut sc = Scanner::new(s);
        let mut metrics: Vec<(&str, f64)> = Vec::new();
        while sc.next_line() {
            if skip_header {
                skip_header = false;
                if is_header_row(sc.clone(), cds) {
                    continue;
                }
            }
            let line = sc.line;
            let mut timestamp = 0;
            let mut error = None;
            let mut col = 0;
            metrics.clear();
            let tags_start = self.tags.len();
            while error.is_none() {
                let column = match sc.next_column() {
                    Ok(Some(column)) => column,
                    Ok(None) => break,
                    Err(e) => {
                        error = Some(e);
                        break;
                    }
                };
                let Some(cd) = cds.get(col) else {
                    // Extra columns are ignored.
                    continue;
                };
                col += 1;
                if cd.is_empty() || column.is_empty() {
                    continue;
                }
                if let Some(format) = &cd.time_format {
                    match format.parse(&column) {
                        Ok(t) => timestamp = t,
                        Err(e) => error = Some(e.context(format!("cannot parse timestamp from {}", q(&column)))),
                    }
                    continue;
                }
                if !cd.tag_name.is_empty() {
                    let name = Cow::Owned(cd.tag_name.clone().into_bytes());
                    self.tags.push(Label { name, value: column });
                    continue;
                }
                if cd.metric_name.is_empty() {
                    panicf!("BUG: unexpected empty MetricName");
                }
                match fastfloat::parse(&column) {
                    Ok(value) => metrics.push((&cd.metric_name, value)),
                    Err(e) => {
                        let msg = format!(
                            "cannot parse metric value for {} from {}",
                            q(cd.metric_name.as_bytes()),
                            q(&column)
                        );
                        error = Some(e.context(msg));
                    }
                }
            }
            if col < cds.len() && error.is_none() {
                error = Some(anyhow!(
                    "missing columns in the csv line {}; got {col} columns; want at least {} columns",
                    q(line),
                    cds.len()
                ));
            }
            if let Some(e) = error {
                errorf!("error when parsing csv line {}: {:#}; skipping this line", q(line), e);
                INVALID_LINES.inc();
                self.tags.truncate(tags_start);
                continue;
            }
            for &(name, value) in &metrics {
                self.push(Cow::Owned(name.as_bytes().to_vec()), tags_start, value, timestamp);
            }
        }
    }
}

fn is_header_row(mut sc: Scanner, cds: &[ColumnDescriptor]) -> bool {
    let mut is_header = false;
    let mut col = 0;
    while let Ok(Some(column)) = sc.next_column() {
        let Some(cd) = cds.get(col) else { continue };
        col += 1;
        if cd.is_empty() || column.is_empty() {
            continue;
        }
        if let Some(format) = &cd.time_format {
            is_header |= format.parse(&column).context("header").is_err();
        }
        if !cd.metric_name.is_empty() {
            is_header |= fastfloat::parse(&column).is_err();
        }
    }
    is_header
}

#[cfg(test)]
mod tests;
