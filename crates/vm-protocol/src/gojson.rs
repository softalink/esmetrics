//! Decoding with the semantics of Go's `encoding/json`, without building a tree.
//!
//! The whole document is checked first, as Go does. Then the caller walks it and decodes into
//! its own values: unknown members are skipped, `null` keeps the existing value (but empties a
//! slice), a repeated member is decoded into what the previous one left, and invalid UTF-8 and
//! lone surrogates become U+FFFD.
use std::borrow::Cow;

use anyhow::{Result, anyhow, bail};

/// Go's `maxNestingDepth`.
const MAX_DEPTH: usize = 10_000;

/// A position in a checked document.
pub(crate) struct Decoder<'a> {
    s: &'a [u8],
    pos: usize,
}

fn syntax_error(s: &[u8], pos: usize, context: &str) -> anyhow::Error {
    match s.get(pos) {
        Some(&c) => anyhow!("invalid character {:?} {context}", char::from(c)),
        None => anyhow!("unexpected end of JSON input"),
    }
}

fn skip_ws(s: &[u8], mut pos: usize) -> usize {
    while s.get(pos).is_some_and(|&c| matches!(c, b' ' | b'\t' | b'\n' | b'\r')) {
        pos += 1;
    }
    pos
}

/// The position after the string starting at `pos`.
fn check_string(s: &[u8], mut pos: usize) -> Result<usize> {
    pos += 1;
    loop {
        match s.get(pos) {
            Some(b'"') => return Ok(pos + 1),
            Some(b'\\') => match s.get(pos + 1) {
                Some(b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't') => pos += 2,
                Some(b'u') if s.get(pos + 2..pos + 6).is_some_and(|h| h.iter().all(u8::is_ascii_hexdigit)) => pos += 6,
                _ => bail!("invalid escape sequence in string"),
            },
            Some(&c) if c >= 0x20 => pos += 1,
            _ => return Err(syntax_error(s, pos, "in string")),
        }
    }
}

/// The position after the number starting at `pos`.
fn check_number(s: &[u8], mut pos: usize) -> Result<usize> {
    let digits = |pos: &mut usize| -> Result<()> {
        let start = *pos;
        while s.get(*pos).is_some_and(u8::is_ascii_digit) {
            *pos += 1;
        }
        if *pos == start {
            return Err(syntax_error(s, start, "in numeric literal"));
        }
        Ok(())
    };
    if s.get(pos) == Some(&b'-') {
        pos += 1;
    }
    if s.get(pos) == Some(&b'0') {
        pos += 1;
    } else {
        digits(&mut pos)?;
    }
    if s.get(pos) == Some(&b'.') {
        pos += 1;
        digits(&mut pos)?;
    }
    if matches!(s.get(pos), Some(b'e' | b'E')) {
        pos += 1;
        if matches!(s.get(pos), Some(b'+' | b'-')) {
            pos += 1;
        }
        digits(&mut pos)?;
    }
    Ok(pos)
}

/// The position of the value after the object key starting at `pos`.
fn check_key(s: &[u8], mut pos: usize) -> Result<usize> {
    pos = skip_ws(s, pos);
    if s.get(pos) != Some(&b'"') {
        return Err(syntax_error(s, pos, "looking for beginning of object key string"));
    }
    pos = skip_ws(s, check_string(s, pos)?);
    if s.get(pos) != Some(&b':') {
        return Err(syntax_error(s, pos, "after object key"));
    }
    Ok(pos + 1)
}

/// Checks the syntax of the whole document, without recursion.
fn check(s: &[u8]) -> Result<()> {
    // The closing brackets of the open containers.
    let mut open = Vec::new();
    let mut pos = 0;
    loop {
        pos = skip_ws(s, pos);
        match s.get(pos) {
            Some(&c @ (b'{' | b'[')) => {
                if open.len() >= MAX_DEPTH {
                    bail!("exceeded max depth");
                }
                let close = if c == b'{' { b'}' } else { b']' };
                pos = skip_ws(s, pos + 1);
                if s.get(pos) != Some(&close) {
                    open.push(close);
                    if c == b'{' {
                        pos = check_key(s, pos)?;
                    }
                    continue;
                }
                pos += 1;
            }
            Some(b'"') => pos = check_string(s, pos)?,
            Some(b'-' | b'0'..=b'9') => pos = check_number(s, pos)?,
            _ => {
                let rest = s.get(pos..).unwrap_or_default();
                let word = [b"true".as_slice(), b"false", b"null"].into_iter().find(|w| rest.starts_with(w));
                pos += word.ok_or_else(|| syntax_error(s, pos, "looking for beginning of value"))?.len();
            }
        }
        // A value has ended; close the containers it ends.
        loop {
            pos = skip_ws(s, pos);
            let Some(&close) = open.last() else {
                if pos < s.len() {
                    return Err(syntax_error(s, pos, "after top-level value"));
                }
                return Ok(());
            };
            match s.get(pos) {
                Some(b',') => {
                    pos += 1;
                    if close == b'}' {
                        pos = check_key(s, pos)?;
                    }
                    break;
                }
                Some(&c) if c == close => {
                    open.pop();
                    pos += 1;
                }
                _ => return Err(syntax_error(s, pos, "after value")),
            }
        }
    }
}

/// Appends the valid UTF-8 parts of `b`, with U+FFFD for every other byte.
fn push_lossy(dst: &mut String, b: &[u8]) {
    for chunk in b.utf8_chunks() {
        dst.push_str(chunk.valid());
        dst.extend(chunk.invalid().iter().map(|_| char::REPLACEMENT_CHARACTER));
    }
}

fn hex4(s: &[u8]) -> Option<u32> {
    u32::from_str_radix(std::str::from_utf8(s.get(..4)?).ok()?, 16).ok()
}

/// The text of a checked string without its quotes.
fn unquote(mut s: &[u8]) -> Cow<'_, str> {
    if !s.contains(&b'\\')
        && let Ok(s) = std::str::from_utf8(s)
    {
        return Cow::Borrowed(s);
    }
    let mut out = String::with_capacity(s.len());
    while let Some(n) = s.iter().position(|&c| c == b'\\') {
        push_lossy(&mut out, &s[..n]);
        let escape = s.get(n + 1).copied().unwrap_or_default();
        s = s.get(n + 2..).unwrap_or_default();
        out.push(match escape {
            b'b' => '\u{8}',
            b'f' => '\u{c}',
            b'n' => '\n',
            b'r' => '\r',
            b't' => '\t',
            b'u' => {
                let mut x = hex4(s).unwrap_or_default();
                s = s.get(4..).unwrap_or_default();
                if (0xD800..0xDC00).contains(&x)
                    && let Some(low) = s.strip_prefix(b"\\u").and_then(hex4)
                    && (0xDC00..0xE000).contains(&low)
                {
                    x = 0x10000 + ((x - 0xD800) << 10) + (low - 0xDC00);
                    s = &s[6..];
                }
                char::from_u32(x).unwrap_or(char::REPLACEMENT_CHARACTER)
            }
            c => char::from(c),
        });
    }
    push_lossy(&mut out, s);
    Cow::Owned(out)
}

/// Whether the member `key` is decoded into the field `name`, an ASCII string. Go folds case,
/// which also maps U+017F to `s` and the Kelvin sign to `k`.
pub(crate) fn is_field(key: &str, name: &str) -> bool {
    let fold = |c: char| match c {
        '\u{17f}' => 'S',
        '\u{212a}' => 'K',
        c => c.to_ascii_uppercase(),
    };
    key.chars().map(fold).eq(name.chars().map(fold))
}

impl<'a> Decoder<'a> {
    pub fn new(s: &'a [u8]) -> Result<Self> {
        check(s)?;
        Ok(Self { s, pos: 0 })
    }

    /// The first byte of the next value.
    fn peek(&mut self) -> u8 {
        self.pos = skip_ws(self.s, self.pos);
        self.s.get(self.pos).copied().unwrap_or_default()
    }

    /// Consumes `c` if it comes next.
    fn eat(&mut self, c: u8) -> bool {
        let found = self.peek() == c;
        self.pos += usize::from(found);
        found
    }

    fn mismatch(&mut self, what: &str) -> anyhow::Error {
        let kind = match self.peek() {
            b'n' => "null",
            b't' | b'f' => "bool",
            b'"' => "string",
            b'[' => "array",
            b'{' => "object",
            _ => "number",
        };
        anyhow!("json: cannot unmarshal {kind} into Go value of type {what}")
    }

    /// The bytes of a string, without the quotes.
    fn raw_string(&mut self) -> &'a [u8] {
        let start = self.pos + 1;
        let mut end = start;
        while self.s.get(end).is_some_and(|&c| c != b'"') {
            end += if self.s[end] == b'\\' { 2 } else { 1 };
        }
        self.pos = end + 1;
        self.s.get(start..end).unwrap_or_default()
    }

    /// The bytes of a number or of `true`, `false` or `null`.
    fn scalar(&mut self) -> &'a [u8] {
        let rest = &self.s[self.pos..];
        let n = rest.iter().position(|&c| matches!(c, b',' | b'}' | b']' | b' ' | b'\t' | b'\n' | b'\r'));
        let n = n.unwrap_or(rest.len());
        self.pos += n;
        &rest[..n]
    }

    /// Skips the next value.
    pub fn skip(&mut self) {
        let mut depth = 0usize;
        loop {
            match self.peek() {
                b'{' | b'[' => {
                    depth += 1;
                    self.pos += 1;
                }
                b'}' | b']' => {
                    depth -= 1;
                    self.pos += 1;
                }
                b',' | b':' => {
                    self.pos += 1;
                    continue;
                }
                b'"' => {
                    self.raw_string();
                }
                _ => {
                    self.scalar();
                }
            }
            if depth == 0 {
                return;
            }
        }
    }

    /// Consumes a `null`, which leaves the value being decoded as it is.
    pub fn null(&mut self) -> bool {
        let null = self.peek() == b'n';
        if null {
            self.scalar();
        }
        null
    }

    /// Calls `member` with every key of an object; it must consume the value. `false` for `null`.
    pub fn object(&mut self, what: &str, mut member: impl FnMut(&mut Self, &str) -> Result<()>) -> Result<bool> {
        if self.null() {
            return Ok(false);
        }
        if !self.eat(b'{') {
            return Err(self.mismatch(what));
        }
        while !self.eat(b'}') {
            self.peek();
            let key = unquote(self.raw_string());
            self.eat(b':');
            member(self, &key)?;
            self.eat(b',');
        }
        Ok(true)
    }

    /// Calls `element` with the index of every element of an array; it must consume the value.
    /// Returns the number of elements, or `None` for `null`.
    pub fn array(
        &mut self,
        what: &str,
        mut element: impl FnMut(&mut Self, usize) -> Result<()>,
    ) -> Result<Option<usize>> {
        if self.null() {
            return Ok(None);
        }
        if !self.eat(b'[') {
            return Err(self.mismatch(what));
        }
        let mut n = 0;
        while !self.eat(b']') {
            element(self, n)?;
            n += 1;
            self.eat(b',');
        }
        Ok(Some(n))
    }

    /// Decodes an array into `dst`, reusing its elements as Go does.
    pub fn slice<T: Default>(
        &mut self,
        dst: &mut Vec<T>,
        mut element: impl FnMut(&mut Self, &mut T) -> Result<()>,
    ) -> Result<()> {
        let n = self.array("slice", |d, i| {
            if i == dst.len() {
                dst.push(T::default());
            }
            element(d, &mut dst[i])
        })?;
        dst.truncate(n.unwrap_or(0));
        Ok(())
    }

    /// The next string, or `None` for `null`.
    pub fn str(&mut self) -> Result<Option<Cow<'a, str>>> {
        match self.peek() {
            b'"' => Ok(Some(unquote(self.raw_string()))),
            _ if self.null() => Ok(None),
            _ => Err(self.mismatch("string")),
        }
    }

    pub fn string(&mut self, dst: &mut String) -> Result<()> {
        if let Some(s) = self.str()? {
            dst.clear();
            dst.push_str(&s);
        }
        Ok(())
    }

    /// Decodes a number that `parse` accepts.
    fn number<T>(&mut self, dst: &mut T, what: &str, parse: impl FnOnce(&str) -> Option<T>) -> Result<()> {
        if self.null() {
            return Ok(());
        }
        if !matches!(self.peek(), b'-' | b'0'..=b'9') {
            return Err(self.mismatch(what));
        }
        let raw = String::from_utf8_lossy(self.scalar());
        *dst =
            parse(&raw).ok_or_else(|| anyhow!("json: cannot unmarshal number {raw} into Go value of type {what}"))?;
        Ok(())
    }

    pub fn float64(&mut self, dst: &mut f64) -> Result<()> {
        self.number(dst, "float64", |s| s.parse().ok().filter(|v: &f64| v.is_finite()))
    }

    pub fn int64(&mut self, dst: &mut i64) -> Result<()> {
        self.number(dst, "int64", |s| s.parse().ok())
    }
}
