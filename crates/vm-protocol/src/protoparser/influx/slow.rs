//! The port of Go's parser, for lines with escapes, quotes or errors.
use anyhow::{Context, Result, anyhow, bail};

use super::{Field, Rows, Tag};
use crate::{fastfloat, quote_bytes as q};

/// Space for unescaped names. Unescaping only shrinks, so the input length is enough.
pub(super) struct Arena<'a> {
    free: &'a mut [u8],
    has_escape_chars: bool,
    has_quoted_fields: bool,
}

impl<'a> Arena<'a> {
    pub(super) fn new(s: &[u8], scratch: &'a mut Vec<u8>) -> Self {
        let has_escape_chars = find(s, b'\\').is_some();
        scratch.clear();
        if has_escape_chars {
            scratch.resize(s.len(), 0);
        }
        Self { free: scratch.as_mut_slice(), has_escape_chars, has_quoted_fields: false }
    }

    /// An arena with fixed flags; call `reserve` before `unescape`.
    #[cfg(test)]
    pub(super) fn for_test(scratch: &'a mut Vec<u8>, has_escape_chars: bool, has_quoted_fields: bool) -> Self {
        scratch.resize(1024, 0);
        Self { free: scratch.as_mut_slice(), has_escape_chars, has_quoted_fields }
    }

    #[cfg(test)]
    pub(super) fn reserve(&self, n: usize) {
        assert!(n <= self.free.len());
    }

    pub(super) fn unescape(&mut self, s: &'a [u8]) -> &'a [u8] {
        if !self.has_escape_chars || find(s, b'\\').is_none() {
            return s;
        }
        let free = std::mem::take(&mut self.free);
        let mut len = 0;
        let mut put = |c: u8| {
            free[len] = c;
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
                Some(ch) => {
                    if !matches!(ch, b' ' | b',' | b'=' | b'\\') {
                        put(b'\\');
                    }
                    put(ch);
                }
            }
        }
        let (head, tail) = free.split_at_mut(len);
        self.free = tail;
        head
    }
}

#[inline]
pub(super) fn find(s: &[u8], c: u8) -> Option<usize> {
    // SAFETY: the pointer and length describe the live slice `s`.
    let p = unsafe { libc::memchr(s.as_ptr().cast(), i32::from(c), s.len()) };
    (!p.is_null()).then(|| p as usize - s.as_ptr() as usize)
}

pub(super) fn unmarshal_row<'a>(rows: &mut Rows<'a>, s: &'a [u8], uc: &mut Arena<'a>) -> Result<()> {
    let s = s.strip_suffix(b"\r").unwrap_or(s);
    // Skip empty lines and comments.
    if s.is_empty() || s[0] == b'#' {
        return Ok(());
    }
    let Some(n) = next_unescaped(s, b' ', uc.has_escape_chars) else {
        bail!("cannot find Whitespace I in {}", q(s));
    };
    let mut measurement_tags = &s[..n];
    let mut s = strip_leading_whitespace(&s[n + 1..]);

    if let Some(n) = next_unescaped(measurement_tags, b',', uc.has_escape_chars) {
        unmarshal_tags(&mut rows.tags, &measurement_tags[n + 1..], uc)?;
        measurement_tags = &measurement_tags[..n];
    }
    // An empty measurement is allowed: the metric names are then the field keys.
    let measurement = uc.unescape(measurement_tags);

    uc.has_quoted_fields = next_unescaped(s, b'"', uc.has_escape_chars).is_some();
    let Some(n) = next_unquoted(s, b' ', uc) else {
        // No timestamp.
        unmarshal_fields(&mut rows.fields, s, uc)?;
        rows.push_row(measurement, 0);
        return Ok(());
    };
    const HTTP_HINT: &str = "please switch from tcp to http protocol for data ingestion; \
        do not set `-influxListenAddr` command-line flag, since it is needed for tcp protocol only";
    if let Err(e) = unmarshal_fields(&mut rows.fields, &s[..n], uc) {
        if s[n + 1..].starts_with(b"HTTP/") {
            bail!(HTTP_HINT);
        }
        return Err(e);
    }
    s = strip_leading_whitespace(&s[n + 1..]);

    // The timestamp is optional, and whitespace may precede an omitted one.
    // See https://github.com/VictoriaMetrics/VictoriaMetrics/issues/10049
    let mut timestamp = 0;
    if !s.is_empty() {
        timestamp = match fastfloat::parse_int64(s) {
            Ok(t) => t,
            Err(_) if s.starts_with(b"HTTP/") => bail!(HTTP_HINT),
            Err(e) => return Err(e).with_context(|| format!("cannot parse timestamp {}", q(s))),
        };
    }
    rows.push_row(measurement, timestamp);
    Ok(())
}

fn unmarshal_tags<'a>(tags: &mut Vec<Tag<'a>>, mut s: &'a [u8], uc: &mut Arena<'a>) -> Result<()> {
    loop {
        let n = next_unescaped(s, b',', uc.has_escape_chars);
        let tag = &s[..n.unwrap_or(s.len())];
        let Some(eq) = next_unescaped(tag, b'=', uc.has_escape_chars) else {
            bail!("missing tag value for {}", q(tag));
        };
        let key = uc.unescape(&tag[..eq]);
        let value = uc.unescape(&tag[eq + 1..]);
        if !key.is_empty() && !value.is_empty() {
            tags.push(Tag { key, value });
        }
        match n {
            Some(n) => s = &s[n + 1..],
            None => return Ok(()),
        }
    }
}

fn unmarshal_fields<'a>(fields: &mut Vec<Field<'a>>, mut s: &'a [u8], uc: &mut Arena<'a>) -> Result<()> {
    loop {
        let n = next_unquoted(s, b',', uc);
        let field = &s[..n.unwrap_or(s.len())];
        let Some(eq) = next_unescaped(field, b'=', uc.has_escape_chars) else {
            bail!("missing field value for {}", q(field));
        };
        let key = uc.unescape(&field[..eq]);
        if key.is_empty() {
            bail!("field key cannot be empty");
        }
        let value = parse_field_value(&field[eq + 1..], uc.has_quoted_fields)
            .map_err(|e| anyhow!("cannot parse field value for {}: {e:#}", q(key)))?;
        fields.push(Field { key, value });
        match n {
            Some(n) => s = &s[n + 1..],
            None => return Ok(()),
        }
    }
}

pub(super) fn parse_field_value(s: &[u8], has_quoted_fields: bool) -> Result<f64> {
    let Some(&last) = s.last() else {
        bail!("field value cannot be empty");
    };
    if has_quoted_fields && s[0] == b'"' {
        if s.len() < 2 || last != b'"' {
            // See https://github.com/VictoriaMetrics/VictoriaMetrics/issues/10067
            bail!(
                "missing closing quote for quoted field value {}; \
                 this may be caused by a raw newline (`\\n`) inside the quoted field value",
                String::from_utf8_lossy(s)
            );
        }
        // Agents sometimes send numbers as strings.
        return Ok(fastfloat::parse_best_effort(&s[1..s.len() - 1]));
    }
    if last == b'i' {
        return Ok(fastfloat::parse_int64(&s[..s.len() - 1])? as f64);
    }
    if last == b'u' {
        return Ok(fastfloat::parse_uint64(&s[..s.len() - 1])? as f64);
    }
    Ok(match s {
        b"t" | b"T" | b"true" | b"True" | b"TRUE" => 1.0,
        b"f" | b"F" | b"false" | b"False" | b"FALSE" => 0.0,
        _ => fastfloat::parse_best_effort(s),
    })
}

pub(super) fn next_unescaped(s: &[u8], ch: u8, has_escape_chars: bool) -> Option<usize> {
    let mut start = 0;
    loop {
        let n = find(&s[start..], ch)?;
        if !has_escape_chars {
            return Some(n);
        }
        let slashes = s[start..start + n].iter().rev().take_while(|&&c| c == b'\\').count();
        if slashes % 2 == 0 {
            return Some(start + n);
        }
        start += n + 1;
    }
}

pub(super) fn next_unquoted(s: &[u8], ch: u8, uc: &Arena) -> Option<usize> {
    let esc = uc.has_escape_chars;
    if !uc.has_quoted_fields {
        return next_unescaped(s, ch, esc);
    }
    let mut start = 0;
    loop {
        let n = next_unescaped(&s[start..], ch, esc)?;
        if !is_in_quote(&s[start..start + n], esc) {
            return Some(start + n);
        }
        start += n + 1;
        start += next_unescaped(&s[start..], b'"', esc)? + 1;
    }
}

fn is_in_quote(mut s: &[u8], has_escape_chars: bool) -> bool {
    let mut is_quote = false;
    while let Some(n) = next_unescaped(s, b'"', has_escape_chars) {
        is_quote = !is_quote;
        s = &s[n + 1..];
    }
    is_quote
}

fn strip_leading_whitespace(s: &[u8]) -> &[u8] {
    &s[s.iter().take_while(|&&c| c == b' ').count()..]
}
