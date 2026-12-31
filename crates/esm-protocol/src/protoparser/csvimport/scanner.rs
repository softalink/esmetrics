use std::borrow::Cow;

use anyhow::{Result, bail};

use crate::protoparser::rows::find;
use crate::quote_bytes as q;

/// Splits CSV data into lines and columns.
#[derive(Clone)]
pub(super) struct Scanner<'a> {
    /// The unread part of the current line.
    pub line: &'a [u8],
    is_last_column: bool,
    failed: bool,
    s: &'a [u8],
}

impl<'a> Scanner<'a> {
    pub(super) fn new(s: &'a [u8]) -> Self {
        Self { line: b"", is_last_column: false, failed: false, s }
    }

    /// Advances to the next non-empty line.
    pub(super) fn next_line(&mut self) -> bool {
        self.line = b"";
        self.failed = false;
        self.is_last_column = false;
        while !self.s.is_empty() {
            let n = find(self.s, b'\n');
            let line = &self.s[..n.unwrap_or(self.s.len())];
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            self.s = &self.s[n.map_or(self.s.len(), |n| n + 1)..];
            if !line.is_empty() {
                self.line = line;
                return true;
            }
        }
        false
    }

    pub(super) fn next_column(&mut self) -> Result<Option<Cow<'a, [u8]>>> {
        if self.is_last_column || self.failed {
            return Ok(None);
        }
        let s = self.line;
        if s.first().is_some_and(|&c| c == b'"' || c == b'\'') {
            let quoted = read_quoted_field(s);
            self.failed = quoted.is_err();
            let (field, mut tail) = quoted?;
            if tail.is_empty() {
                self.is_last_column = true;
            } else {
                if tail[0] != b',' {
                    self.failed = true;
                    bail!("missing comma after quoted field in {}", q(s));
                }
                tail = &tail[1..];
            }
            self.line = tail;
            return Ok(Some(field));
        }
        let column = match find(s, b',') {
            Some(n) => {
                self.line = &s[n + 1..];
                &s[..n]
            }
            None => {
                self.line = b"";
                self.is_last_column = true;
                s
            }
        };
        Ok(Some(Cow::Borrowed(column)))
    }
}

/// Reads the field starting with a quote; a doubled quote stands for itself.
pub(super) fn read_quoted_field(s: &[u8]) -> Result<(Cow<'_, [u8]>, &[u8])> {
    let quote = s[0];
    let mut offset = 1;
    let mut buf = Vec::new();
    loop {
        let Some(n) = find(&s[offset..], quote) else {
            bail!("missing closing quote for {}", q(s));
        };
        let part = &s[offset..offset + n];
        offset += n + 1;
        if s.get(offset) != Some(&quote) {
            let field = if buf.is_empty() {
                Cow::Borrowed(part)
            } else {
                buf.extend_from_slice(part);
                Cow::Owned(buf)
            };
            return Ok((field, &s[offset..]));
        }
        buf.extend_from_slice(part);
        buf.push(quote);
        offset += 1;
    }
}

#[cfg(test)]
mod tests;
