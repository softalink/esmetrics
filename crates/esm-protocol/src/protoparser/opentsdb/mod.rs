//! `lib/protoparser/opentsdb`: the OpenTSDB telnet `put` protocol.
pub mod stream;

use crate::protoparser::go_int64;
use std::borrow::Cow;
use std::sync::{Arc, LazyLock};

use anyhow::{Context, Result, bail};
use esm_runtime::errorf;
use esm_runtime::metrics::{Counter, get_or_create_counter};

pub use super::rows::{Row, Rows};
use super::rows::{find, lines};
use crate::prompb::Label;
use crate::{fastfloat, quote_bytes as q};

static INVALID_LINES: LazyLock<Arc<Counter>> =
    LazyLock::new(|| get_or_create_counter("vm_rows_invalid_total{type=\"opentsdb\"}"));
inventory::submit! { esm_runtime::metrics::Init(|| { LazyLock::force(&INVALID_LINES); }) }

fn trim_leading_spaces(s: &[u8]) -> &[u8] {
    &s[s.iter().take_while(|&&c| c == b' ').count()..]
}

impl<'a> Rows<'a> {
    /// Parses `put` lines, replacing the current rows. Invalid lines are logged and skipped.
    ///
    /// See <http://opentsdb.net/docs/build/html/api_telnet/put.html>
    pub fn unmarshal_opentsdb(&mut self, s: &'a [u8]) {
        self.clear();
        for line in lines(s).filter(|l| !l.is_empty()) {
            let tags_start = self.tags.len();
            if let Err(e) = self.unmarshal_opentsdb_row(line) {
                self.tags.truncate(tags_start);
                errorf!("cannot unmarshal OpenTSDB line {}: {:#}", q(line), e);
                INVALID_LINES.inc();
            }
        }
    }

    fn unmarshal_opentsdb_row(&mut self, line: &'a [u8]) -> Result<()> {
        let s = trim_leading_spaces(line);
        let Some(s) = s.strip_prefix(b"put ") else {
            bail!("missing `put ` prefix in {}", q(s));
        };
        let s = trim_leading_spaces(s);
        let Some(n) = find(s, b' ') else {
            bail!("cannot find whitespace between metric and timestamp in {}", q(s));
        };
        let metric = &s[..n];
        if metric.is_empty() {
            bail!("metric cannot be empty");
        }
        let tail = trim_leading_spaces(&s[n + 1..]);
        let Some(n) = find(tail, b' ') else {
            bail!("cannot find whitespace between timestamp and value in {}", q(s));
        };
        let timestamp =
            fastfloat::parse(&tail[..n]).with_context(|| format!("cannot parse timestamp from {}", q(&tail[..n])))?;
        let tail = trim_leading_spaces(&tail[n + 1..]);
        let (value_str, tags_str) = find(tail, b' ').map_or((tail, &b""[..]), |n| (&tail[..n], &tail[n + 1..]));
        let value = fastfloat::parse(value_str).with_context(|| format!("cannot parse value from {}", q(value_str)))?;
        let tags_start = self.tags.len();
        unmarshal_tags(&mut self.tags, tags_str).with_context(|| format!("cannot unmarshal tags in {}", q(s)))?;
        self.push(Cow::Borrowed(metric), tags_start, value, go_int64(timestamp));
        Ok(())
    }
}

fn unmarshal_tags<'a>(tags: &mut Vec<Label<'a>>, s: &'a [u8]) -> Result<()> {
    for tag in s.split(|&c| c == b' ').filter(|t| !t.is_empty()) {
        let Some(n) = find(tag, b'=') else {
            bail!("missing tag value for {}", q(tag));
        };
        let (key, value) = (&tag[..n], &tag[n + 1..]);
        if !key.is_empty() && !value.is_empty() {
            tags.push(Label::new(key, value));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
