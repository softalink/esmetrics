//! `lib/protoparser/graphite`: the Graphite plaintext protocol.
pub mod stream;

use crate::protoparser::go_int64;
use std::borrow::Cow;
use std::sync::{Arc, LazyLock};

use anyhow::{Context, Result, anyhow, bail};
use esm_runtime::metrics::{Counter, get_or_create_counter};
use esm_runtime::{errorf, flag};

pub use super::rows::{Row, Rows};
use super::rows::{find, lines};
use crate::prompb::Label;
use crate::{fastfloat, quote_bytes as q};

flag!(SANITIZE_METRIC_NAME: bool, "graphite.sanitizeMetricName", false,
    "Sanitize metric names for the ingested Graphite data. \
     See https://docs.victoriametrics.com/victoriametrics/integrations/graphite/#ingesting");

static INVALID_LINES: LazyLock<Arc<Counter>> =
    LazyLock::new(|| get_or_create_counter("vm_rows_invalid_total{type=\"graphite\"}"));
inventory::submit! { esm_runtime::metrics::Init(|| { LazyLock::force(&INVALID_LINES); }) }

/// Collapses repeated dots and replaces the remaining unsupported characters with `_`.
fn sanitize(s: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len());
    for c in String::from_utf8_lossy(s).chars() {
        match c {
            '.' if out.last() == Some(&b'.') => {}
            'a'..='z' | 'A'..='Z' | '0'..='9' | ':' | '_' | '.' => out.push(c as u8),
            _ => out.push(b'_'),
        }
    }
    out
}

fn maybe_sanitize(s: &[u8], enabled: bool) -> Cow<'_, [u8]> {
    if enabled { Cow::Owned(sanitize(s)) } else { Cow::Borrowed(s) }
}

/// Parses `metric[;tag=value]*`, appending the tags to `tags`; returns the metric name.
pub fn unmarshal_metric_and_tags<'a>(s: &'a [u8], tags: &mut Vec<Label<'a>>) -> Result<Cow<'a, [u8]>> {
    split_metric_and_tags(s, tags, *SANITIZE_METRIC_NAME.get())
}

fn split_metric_and_tags<'a>(s: &'a [u8], tags: &mut Vec<Label<'a>>, sanitize: bool) -> Result<Cow<'a, [u8]>> {
    let n = find(s, b';');
    if let Some(n) = n {
        for tag in s[n + 1..].split(|&c| c == b';') {
            // A tag without `=` has an empty value.
            // See https://github.com/VictoriaMetrics/VictoriaMetrics/issues/1100
            let (key, value) = find(tag, b'=').map_or((tag, &b""[..]), |i| (&tag[..i], &tag[i + 1..]));
            let key = maybe_sanitize(key, sanitize);
            if !key.is_empty() && !value.is_empty() {
                tags.push(Label { name: key, value: Cow::Borrowed(value) });
            }
        }
    }
    let metric = maybe_sanitize(&s[..n.unwrap_or(s.len())], sanitize);
    if metric.is_empty() {
        bail!("metric cannot be empty");
    }
    Ok(metric)
}

/// Graphite separates the parts of a line with spaces or tabs.
fn is_separator(c: u8) -> bool {
    c == b' ' || c == b'\t'
}

fn trim_end(s: &[u8]) -> &[u8] {
    &s[..s.len() - s.iter().rev().take_while(|&&c| is_separator(c)).count()]
}

fn trim_start(s: &[u8]) -> &[u8] {
    &s[s.iter().take_while(|&&c| is_separator(c)).count()..]
}

fn last_separator(s: &[u8]) -> Option<usize> {
    s.iter().rposition(|&c| is_separator(c))
}

impl<'a> Rows<'a> {
    /// Parses Graphite lines, replacing the current rows. Invalid lines are logged and skipped.
    ///
    /// See <https://graphite.readthedocs.io/en/latest/feeding-carbon.html#the-plaintext-protocol>
    pub fn unmarshal_graphite(&mut self, s: &'a [u8]) {
        self.unmarshal_graphite_with(s, *SANITIZE_METRIC_NAME.get());
    }

    fn unmarshal_graphite_with(&mut self, s: &'a [u8], sanitize: bool) {
        self.clear();
        for line in lines(s) {
            let line = trim_start(line);
            if line.is_empty() {
                continue;
            }
            let tags_start = self.tags.len();
            if let Err(e) = self.unmarshal_graphite_row(line, sanitize) {
                self.tags.truncate(tags_start);
                errorf!("cannot unmarshal Graphite line {}: {:#}", q(line), e);
                INVALID_LINES.inc();
            }
        }
    }

    fn unmarshal_graphite_row(&mut self, line: &'a [u8], sanitize: bool) -> Result<()> {
        let s = trim_end(line);
        let Some(n) = last_separator(s) else {
            bail!("cannot find separator between value and timestamp in {}", q(line));
        };
        let mut timestamp_str = &s[n + 1..];
        let s = trim_end(&s[..n]);
        let (metric_and_tags, value_str) = match last_separator(s) {
            Some(n) => (trim_start(&s[..n]), &s[n + 1..]),
            None => {
                // The timestamp is missing.
                let value = std::mem::take(&mut timestamp_str);
                (trim_start(s), value)
            }
        };
        let metric_and_tags = trim_end(metric_and_tags);
        let tags_start = self.tags.len();
        let metric = split_metric_and_tags(metric_and_tags, &mut self.tags, sanitize).map_err(|e| {
            anyhow!("cannot parse metric and tags from {}: {e:#}; original line: {}", q(metric_and_tags), q(line))
        })?;
        let mut timestamp = 0;
        if !timestamp_str.is_empty() {
            let ts = fastfloat::parse(timestamp_str)
                .with_context(|| format!("cannot unmarshal timestamp from {}", q(timestamp_str)))?;
            timestamp = go_int64(ts);
        }
        let value = fastfloat::parse(value_str)
            .with_context(|| format!("cannot unmarshal metric value from {}", q(value_str)))?;
        self.push(metric, tags_start, value, timestamp);
        Ok(())
    }
}

#[cfg(test)]
mod tests;
