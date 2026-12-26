//! `lib/protoparser/prometheus`: the Prometheus text exposition format.
mod diff;
pub mod stream;
mod util;

use crate::protoparser::go_int64;
use std::borrow::Cow;
use std::sync::{Arc, LazyLock};

use anyhow::{Context, Result, anyhow, bail};
use vm_runtime::logger;
use vm_runtime::metrics::{Counter, get_or_create_counter};

pub use diff::{are_identical_series_fast, get_rows_diff};
pub use util::must_parse_prom_metrics;

use crate::arena::{Arena, recycle_vec};
use crate::prompb::MetricType;
use crate::{fastfloat, quote_bytes as q};

/// A Prometheus tag.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Tag<'a> {
    pub key: &'a [u8],
    pub value: &'a [u8],
}

/// A parsed row, borrowing from [`Rows`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Row<'r, 'a> {
    pub metric: &'a [u8],
    pub tags: &'r [Tag<'a>],
    pub value: f64,
    pub timestamp: i64,
}

#[derive(Clone, Copy)]
struct RowRec<'a> {
    metric: &'a [u8],
    tags_end: u32,
    value: f64,
    timestamp: i64,
}

/// The metadata of a metric family.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Metadata<'a> {
    pub metric: &'a [u8],
    pub metric_type: MetricType,
    pub help: Cow<'a, [u8]>,
}

static ROWS_READ_SCRAPE: LazyLock<Arc<Counter>> =
    LazyLock::new(|| get_or_create_counter("vm_protoparser_rows_read_total{type=\"promscrape\"}"));
static METADATA_READ_SCRAPE: LazyLock<Arc<Counter>> =
    LazyLock::new(|| get_or_create_counter("vm_protoparser_metadata_read_total{type=\"promscrape\"}"));
static INVALID_LINES: LazyLock<Arc<Counter>> =
    LazyLock::new(|| get_or_create_counter("vm_rows_invalid_total{type=\"prometheus\"}"));
inventory::submit! {
    vm_runtime::metrics::Init(|| {
        LazyLock::force(&ROWS_READ_SCRAPE);
        LazyLock::force(&METADATA_READ_SCRAPE);
        LazyLock::force(&INVALID_LINES);
    })
}

/// Receives the message of every invalid line. `None` logs it.
pub type ErrLogger<'f> = Option<&'f dyn Fn(&str)>;

/// Passes `message` to `err_logger`, or logs it with the caller's location, as Go's `stdErrLogger`
/// does with `ErrorfSkipframes(1, ..)`.
#[track_caller]
fn report(err_logger: ErrLogger, message: String) {
    match err_logger {
        Some(f) => f(&message),
        None => logger::errorf_skipframes("{}", format_args!("{message}")),
    }
}

/// The rows and tags of one block of lines. Reuse it with [`Rows::recycle`].
#[derive(Default)]
pub struct Rows<'a> {
    rows: Vec<RowRec<'a>>,
    tags: Vec<Tag<'a>>,
}

impl<'a> Rows<'a> {
    /// Empties the arrays, so they can hold rows of another buffer.
    pub fn recycle<'b>(self) -> Rows<'b> {
        Rows { rows: recycle_vec(self.rows), tags: recycle_vec(self.tags) }
    }

    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    pub fn iter(&self) -> impl ExactSizeIterator<Item = Row<'_, 'a>> {
        let mut tags_start = 0;
        self.rows.iter().map(move |r| {
            let row = Row {
                metric: r.metric,
                tags: &self.tags[tags_start..r.tags_end as usize],
                value: r.value,
                timestamp: r.timestamp,
            };
            tags_start = r.tags_end as usize;
            row
        })
    }

    /// Calls `f` for the timestamp of every row.
    pub fn for_each_timestamp(&mut self, mut f: impl FnMut(&mut i64)) {
        self.rows.iter_mut().for_each(|r| f(&mut r.timestamp));
    }

    /// Parses the lines of `s`, replacing the current rows. Invalid lines are passed to
    /// `err_logger` and skipped. `scratch` holds unescaped values.
    pub fn unmarshal_with_err_logger(&mut self, s: &'a [u8], scratch: &'a mut Vec<u8>, err_logger: ErrLogger) {
        self.parse(s, scratch, None, err_logger);
    }

    /// Like [`Rows::unmarshal_with_err_logger`], also collecting `HELP` and `TYPE` lines into `metadata`.
    pub fn unmarshal_with_metadata(
        &mut self,
        metadata: &mut Vec<Metadata<'a>>,
        s: &'a [u8],
        scratch: &'a mut Vec<u8>,
        err_logger: ErrLogger,
    ) {
        metadata.clear();
        self.parse(s, scratch, Some(metadata), err_logger);
    }

    fn parse(
        &mut self,
        mut s: &'a [u8],
        scratch: &'a mut Vec<u8>,
        mut metadata: Option<&mut Vec<Metadata<'a>>>,
        err_logger: ErrLogger,
    ) {
        self.rows.clear();
        self.tags.clear();
        let no_escapes = find(s, b'\\').is_none();
        let mut arena = Arena::new(scratch, if no_escapes { 0 } else { s.len() });
        while !s.is_empty() {
            let n = find(s, b'\n');
            let line = &s[..n.unwrap_or(s.len())];
            match &mut metadata {
                Some(mds) if skip_leading_whitespace(line).first() == Some(&b'#') => {
                    unmarshal_metadata(mds, line, &mut arena, err_logger);
                }
                _ => self.unmarshal_row(line, &mut arena, no_escapes, err_logger),
            }
            s = &s[n.map_or(s.len(), |n| n + 1)..];
        }
        ROWS_READ_SCRAPE.add(self.rows.len() as u64);
        if let Some(mds) = metadata {
            METADATA_READ_SCRAPE.add(mds.len() as u64);
        }
    }

    fn unmarshal_row(&mut self, line: &'a [u8], arena: &mut Arena<'a>, no_escapes: bool, err_logger: ErrLogger) {
        let s = skip_leading_whitespace(line.strip_suffix(b"\r").unwrap_or(line));
        if s.is_empty() || s[0] == b'#' {
            return;
        }
        let tags_len = self.tags.len();
        match parse_row(s, &mut self.tags, arena, no_escapes) {
            Ok((metric, value, timestamp)) => {
                self.rows.push(RowRec { metric, tags_end: self.tags.len() as u32, value, timestamp });
            }
            Err(e) => {
                self.tags.truncate(tags_len);
                report(err_logger, format!("cannot unmarshal Prometheus line {}: {e:#}", q(s)));
                INVALID_LINES.inc();
            }
        }
    }
}

fn find(s: &[u8], c: u8) -> Option<usize> {
    // SAFETY: the pointer and length describe the live slice `s`.
    let p = unsafe { libc::memchr(s.as_ptr().cast(), i32::from(c), s.len()) };
    (!p.is_null()).then(|| p as usize - s.as_ptr() as usize)
}

fn is_space(c: u8) -> bool {
    c == b' ' || c == b'\t'
}

fn skip_leading_whitespace(s: &[u8]) -> &[u8] {
    &s[s.iter().take_while(|&&c| is_space(c)).count()..]
}

fn skip_trailing_whitespace(s: &[u8]) -> &[u8] {
    &s[..s.len() - s.iter().rev().take_while(|&&c| is_space(c)).count()]
}

fn next_whitespace(s: &[u8]) -> Option<usize> {
    s.iter().position(|&c| is_space(c))
}

fn parse_value(s: &[u8], what: &str) -> Result<f64> {
    fastfloat::parse(s).with_context(|| format!("cannot parse {what} {}", q(s)))
}

fn parse_row<'a>(
    s: &'a [u8],
    tags: &mut Vec<Tag<'a>>,
    arena: &mut Arena<'a>,
    no_escapes: bool,
) -> Result<(&'a [u8], f64, i64)> {
    let mut s = skip_leading_whitespace(s);
    let mut n = find(s, b'{');
    if let Some(brace) = n
        && find(&s[..brace], b'#').is_some()
        && let Some(i) = next_whitespace(&s[..brace])
        && find(&s[i..brace], b'#').is_some()
    {
        // The `{` belongs to a trailing comment.
        n = None;
    }
    let metric;
    if let Some(brace) = n {
        let mut name = skip_trailing_whitespace(&s[..brace]);
        s = unmarshal_tags(&mut name, tags, &s[brace + 1..], arena, no_escapes).context("cannot unmarshal tags")?;
        s = s.strip_prefix(b" ").unwrap_or(s);
        metric = name;
    } else {
        let Some(n) = next_whitespace(s) else {
            bail!("missing value");
        };
        metric = &s[..n];
        s = &s[n + 1..];
    }
    if metric.is_empty() {
        bail!("metric cannot be empty");
    }
    s = skip_leading_whitespace(s);
    // Skip a trailing comment.
    s = &s[..find(s, b'#').unwrap_or(s.len())];
    if s.is_empty() {
        bail!("value cannot be empty");
    }
    let Some(n) = next_whitespace(s) else {
        return Ok((metric, parse_value(s, "value")?, 0));
    };
    let value = parse_value(&s[..n], "value")?;
    s = skip_leading_whitespace(&s[n + 1..]);
    if s.is_empty() {
        // There is no timestamp, only trailing whitespace.
        return Ok((metric, value, 0));
    }
    let mut ts = parse_value(skip_trailing_whitespace(s), "timestamp")?;
    if (-2_147_483_648.0..2_147_483_648.0).contains(&ts) {
        // It looks like OpenMetrics, which uses seconds; the Prometheus format uses milliseconds.
        ts *= 1000.0;
    }
    Ok((metric, value, go_int64(ts)))
}

fn unmarshal_quoted_string<'a>(s: &'a [u8], arena: &mut Arena<'a>, no_escapes: bool) -> Result<(&'a [u8], &'a [u8])> {
    if s.first() != Some(&b'"') {
        bail!("missing starting double quote in string: {}", q(s));
    }
    let n = if no_escapes { find(&s[1..], b'"').map(|n| n + 1) } else { find_closing_quote(s) };
    let Some(n) = n else {
        bail!("missing closing double quote in string: {}", q(s));
    };
    let value = &s[1..n];
    let value = if no_escapes { value } else { unescape_value(value, arena) };
    Ok((value, &s[n + 1..]))
}

fn unmarshal_tags<'a>(
    metric: &mut &'a [u8],
    tags: &mut Vec<Tag<'a>>,
    mut s: &'a [u8],
    arena: &mut Arena<'a>,
    no_escapes: bool,
) -> Result<&'a [u8]> {
    loop {
        s = skip_leading_whitespace(s);
        let Some(n) = find(s, b'"') else {
            if s.first() == Some(&b'}') {
                return Ok(&s[1..]);
            }
            bail!("missing value for tag {}", q(s));
        };
        // A quoted metric or label name (Prometheus UTF-8 syntax) has no key before the quote.
        let possible_key = skip_trailing_whitespace(&s[..n]);
        let possible_key_len = possible_key.len();
        let key;
        if possible_key_len == 0 {
            (key, s) = unmarshal_quoted_string(s, arena, no_escapes)?;
            s = skip_leading_whitespace(s);
            if let Some(&c) = s.first() {
                if c == b',' || c == b'}' {
                    if !metric.is_empty() {
                        bail!("metric name {} already set, duplicate metric name  {}", q(metric), q(key));
                    }
                    *metric = key;
                    if s.len() > 1 && c == b',' {
                        s = &s[1..];
                    }
                    continue;
                } else if c != b'=' {
                    bail!("missing value for quoted tag {}", q(key));
                }
                s = skip_leading_whitespace(&s[1..]);
            }
        } else {
            if possible_key[possible_key_len - 1] != b'=' {
                bail!("missing value for unquoted tag {}", q(s));
            }
            key = skip_trailing_whitespace(skip_leading_whitespace(&s[..possible_key_len - 1]));
            s = skip_leading_whitespace(&s[possible_key_len..]);
        }
        let value;
        (value, s) = unmarshal_quoted_string(s, arena, no_escapes)?;
        if !key.is_empty() {
            // Empty values are kept, so they can override the existing ones.
            tags.push(Tag { key, value });
        }
        s = skip_leading_whitespace(s);
        match s.first() {
            Some(b'}') => return Ok(&s[1..]),
            Some(b',') => s = &s[1..],
            _ => return Err(anyhow!("missing comma after tag {}={}", String::from_utf8_lossy(key), q(value))),
        }
    }
}

/// The position of the quote closing the string `s`, which starts with a quote.
fn find_closing_quote(s: &[u8]) -> Option<usize> {
    if s.first() != Some(&b'"') {
        return None;
    }
    let mut off = 1;
    loop {
        let n = find(&s[off..], b'"')?;
        if prev_backslashes_count(&s[off..off + n]) % 2 == 0 {
            return Some(off + n);
        }
        off += n + 1;
    }
}

fn unescape_value<'a>(s: &'a [u8], arena: &mut Arena<'a>) -> &'a [u8] {
    if find(s, b'\\').is_none() {
        return s;
    }
    arena.alloc(|dst| unescape_into(dst, s))
}

/// Unescapes `s` into `dst`, which must be at least as long, and returns the written length.
fn unescape_into(dst: &mut [u8], s: &[u8]) -> usize {
    let mut len = 0;
    let mut put = |c: u8| {
        dst[len] = c;
        len += 1;
    };
    let mut rest = s.iter().copied();
    while let Some(c) = rest.next() {
        if c != b'\\' {
            put(c);
            continue;
        }
        match rest.next() {
            None => put(b'\\'),
            Some(b'\\') => put(b'\\'),
            Some(b'"') => put(b'"'),
            Some(b'n') => put(b'\n'),
            Some(other) => {
                put(b'\\');
                put(other);
            }
        }
    }
    len
}

/// Appends `s` to `dst` with `\`, `"` and newlines escaped.
pub fn append_escaped_value(dst: &mut Vec<u8>, s: &[u8]) {
    for &c in s {
        match c {
            b'\\' => dst.extend_from_slice(b"\\\\"),
            b'"' => dst.extend_from_slice(b"\\\""),
            b'\n' => dst.extend_from_slice(b"\\n"),
            c => dst.push(c),
        }
    }
}

fn prev_backslashes_count(s: &[u8]) -> usize {
    s.iter().rev().take_while(|&&c| c == b'\\').count()
}

fn unmarshal_metadata<'a>(dst: &mut Vec<Metadata<'a>>, line: &'a [u8], arena: &mut Arena<'a>, err_logger: ErrLogger) {
    let s = skip_leading_whitespace(line.strip_suffix(b"\r").unwrap_or(line));
    let Some(s) = s.strip_prefix(b"# ") else {
        return;
    };
    let Some(idx) = next_whitespace(s) else {
        return;
    };
    let (is_type, is_help) = match &s[..idx] {
        b"HELP" => (false, true),
        b"TYPE" => (true, false),
        _ => return,
    };
    let s = &s[idx + 1..];
    let Some(idx) = next_whitespace(s) else {
        // HELP may be empty.
        if !(is_help && !s.is_empty()) {
            report(err_logger, format!("cannot unmarshal metadata line {}: wrong exposition format", q(line)));
        }
        return;
    };
    let (metric, comment) = (&s[..idx], &s[idx + 1..]);

    if dst.last().is_none_or(|md| md.metric != metric) {
        dst.push(Metadata::default());
    }
    let Some(md) = dst.last_mut() else { return };
    md.metric = metric;

    if is_type {
        md.metric_type = match comment {
            b"counter" => MetricType::COUNTER,
            b"gauge" => MetricType::GAUGE,
            b"histogram" => MetricType::HISTOGRAM,
            b"summary" => MetricType::SUMMARY,
            b"untyped" | b"unknown" => MetricType::UNKNOWN,
            b"info" => MetricType::INFO,
            b"gaugehistogram" => MetricType::GAUGE_HISTOGRAM,
            b"stateset" => MetricType::STATESET,
            _ => {
                report(err_logger, format!("cannot unmarshal metadata line {}: TYPE is invalid", q(line)));
                dst.pop();
                return;
            }
        };
        return;
    }
    md.help = if find(comment, b'\\').is_none() {
        Cow::Borrowed(comment)
    } else {
        Cow::Borrowed(arena.alloc(|dst| unescape_into(dst, comment)))
    };
}

#[cfg(test)]
mod tests;
