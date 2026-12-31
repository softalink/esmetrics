//! Port of `lexer.go`. It works on bytes, since an escape may split a multi-byte char.

use anyhow::{Result, anyhow, bail};
use esm_runtime::gofmt;

fn quoted(s: &[u8]) -> String {
    gofmt::quote(&String::from_utf8_lossy(s))
}

pub(super) struct Lexer<'a> {
    /// The current token; empty means EOF.
    pub token: &'a [u8],
    tail: &'a [u8],
    /// The sticky error.
    err: Option<String>,
}

impl<'a> Lexer<'a> {
    pub fn new(s: &'a [u8]) -> Self {
        Self { token: b"", tail: s, err: None }
    }

    pub fn context(&self) -> String {
        let mut c = self.token.to_vec();
        c.extend_from_slice(self.tail);
        String::from_utf8_lossy(&c).into_owned()
    }

    pub fn next_token(&mut self) -> Result<()> {
        if let Some(err) = &self.err {
            bail!("{err}");
        }
        match self.scan() {
            Ok(token) => {
                self.token = token;
                Ok(())
            }
            Err(err) => {
                self.err = Some(format!("{err:#}"));
                Err(err)
            }
        }
    }

    fn scan(&mut self) -> Result<&'a [u8]> {
        // Skip whitespace
        let mut s = self.tail;
        while s.first().is_some_and(|&c| is_space_char(c)) {
            s = &s[1..];
        }
        self.tail = s;
        let Some(&first) = s.first() else { return Ok(b"") };
        let token = match first {
            b'(' | b')' | b',' | b'|' | b'=' | b'+' | b'-' => &s[..1],
            _ if is_string_prefix(s) => scan_string(s)?,
            _ if is_positive_number_prefix(s) => scan_positive_number(s)?,
            _ => scan_ident(s)?,
        };
        self.tail = &s[token.len()..];
        Ok(token)
    }
}

pub(super) fn scan_string(s: &[u8]) -> Result<&[u8]> {
    if s.len() < 2 {
        bail!("cannot find end of string in {}", quoted(s));
    }
    let quote = s[0];
    let mut i = 1;
    loop {
        let Some(n) = s[i..].iter().position(|&c| c == quote) else {
            bail!("cannot find closing quote {} for the string {}", quote as char, quoted(s));
        };
        i += n;
        let backslashes = s[..i].iter().rev().take_while(|&&c| c == b'\\').count();
        if backslashes % 2 == 0 {
            return Ok(&s[..=i]);
        }
        i += 1;
    }
}

fn count_while(s: &[u8], mut i: usize, pred: fn(u8) -> bool) -> usize {
    while i < s.len() && pred(s[i]) {
        i += 1;
    }
    i
}

fn scan_positive_number(s: &[u8]) -> Result<&[u8]> {
    // Scan integer part. It may be empty if fractional part exists.
    let (skip_chars, is_hex) = scan_special_integer_prefix(s);
    if is_hex {
        // Scan integer hex number
        let i = count_while(s, skip_chars, is_hex_char);
        if i == skip_chars {
            bail!("number cannot be empty");
        }
        return Ok(&s[..i]);
    }
    let mut i = count_while(s, skip_chars, is_decimal_char);
    if i == s.len() {
        if i == skip_chars {
            bail!("number cannot be empty");
        }
        return Ok(s);
    }
    if !matches!(s[i], b'.' | b'e' | b'E') {
        return Ok(&s[..i]);
    }
    if s[i] == b'.' {
        // Scan fractional part. It cannot be empty.
        i += 1;
        let j = count_while(s, i, is_decimal_char);
        if j == i {
            bail!("missing fractional part in {}", quoted(s));
        }
        i = j;
        if i == s.len() {
            return Ok(s);
        }
    }
    if !matches!(s[i], b'e' | b'E') {
        return Ok(&s[..i]);
    }
    i += 1;
    // Scan exponent part.
    let missing = || anyhow!("missing exponent part in {}", quoted(s));
    if i == s.len() {
        return Err(missing());
    }
    if s[i] == b'-' || s[i] == b'+' {
        i += 1;
    }
    let j = count_while(s, i, is_decimal_char);
    if j == i {
        return Err(missing());
    }
    Ok(&s[..j])
}

fn scan_ident(s: &[u8]) -> Result<&[u8]> {
    let mut i = 0;
    while i < s.len() {
        match s[i] {
            b'\\' => {
                // Skip the next char, since it is escaped
                i += 2;
                if i > s.len() {
                    bail!("missing escaped char in the end of {}", quoted(s));
                }
            }
            b'[' => {
                let Some(n) = s[i + 1..].iter().position(|&c| c == b']') else {
                    bail!("missing `]` char in {}", quoted(s));
                };
                i += n + 2;
            }
            b'{' => {
                let Some(n) = s[i + 1..].iter().position(|&c| c == b'}') else {
                    bail!("missing '}}' char in {}", quoted(s));
                };
                i += n + 2;
            }
            b'*' | b'.' => i += 1,
            c if is_ident_char(c) => i += 1,
            _ => break,
        }
    }
    if i == 0 {
        bail!("cannot find a single ident char in {}", quoted(s));
    }
    Ok(&s[..i])
}

pub(super) fn unescape_ident(s: &[u8]) -> String {
    let mut dst = Vec::with_capacity(s.len());
    let mut s = s;
    while let Some(n) = s.iter().position(|&c| c == b'\\') {
        dst.extend_from_slice(&s[..n]);
        s = &s[n + 1..];
        let Some(&c) = s.first() else { break };
        let hex = |b: u8| (b as char).to_digit(16);
        let byte = match s {
            [b'x', h1, h2, ..] => hex(*h1).zip(hex(*h2)).map(|(h1, h2)| (h1 << 4 | h2) as u8),
            _ => None,
        };
        match byte {
            Some(b) => {
                dst.push(b);
                s = &s[3..];
            }
            None => {
                dst.push(c);
                s = &s[1..];
            }
        }
    }
    dst.extend_from_slice(s);
    String::from_utf8(dst).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())
}

fn is_metric_expr_char(c: u8) -> bool {
    matches!(c, b'.' | b'*' | b'[' | b']' | b'{' | b'}' | b',')
}

pub(super) fn append_escaped_ident(dst: &mut String, s: &[u8]) {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let hex_escape = |dst: &mut String, c: u8| {
        dst.push_str("\\x");
        dst.push(HEX[usize::from(c >> 4)] as char);
        dst.push(HEX[usize::from(c & 0xf)] as char);
    };
    for (i, &c) in s.iter().enumerate() {
        if is_ident_char(c) || is_metric_expr_char(c) {
            if i == 0 && !is_first_ident_char(c) {
                // hex-encode the first char
                hex_escape(dst, c);
            } else {
                dst.push(c as char);
            }
        } else if (0x20..0x7f).contains(&c) {
            // Leave ASCII printable chars as is
            dst.push('\\');
            dst.push(c as char);
        } else {
            // hex-encode non-printable chars
            hex_escape(dst, c);
        }
    }
}

pub(super) fn is_bool(s: &str) -> bool {
    let s = s.to_lowercase();
    s == "true" || s == "false"
}

pub(super) fn is_string_prefix(s: &[u8]) -> bool {
    matches!(s.first(), Some(b'"' | b'\''))
}

pub(super) fn is_positive_number_prefix(s: &[u8]) -> bool {
    match s {
        [c, ..] if is_decimal_char(*c) => true,
        // Check for .234 numbers
        [b'.', c, ..] => is_decimal_char(*c),
        _ => false,
    }
}

/// Returns the length of the prefix of an octal, hex or binary number and whether it is hex.
pub(super) fn scan_special_integer_prefix(s: &[u8]) -> (usize, bool) {
    let [b'0', c, ..] = s else { return (0, false) };
    match c.to_ascii_lowercase() {
        // octal number: 0123
        b'0'..=b'9' => (1, false),
        b'x' => (2, true),
        // 0o or 0b prefix
        b'o' | b'b' => (2, false),
        _ => (0, false),
    }
}

fn is_decimal_char(c: u8) -> bool {
    c.is_ascii_digit()
}

fn is_hex_char(c: u8) -> bool {
    c.is_ascii_hexdigit()
}

pub(super) fn is_ident_prefix(s: &[u8]) -> bool {
    // A backslash is an escape char for the next char.
    matches!(s.first(), Some(&c) if c == b'\\' || is_first_ident_char(c))
}

fn is_first_ident_char(c: u8) -> bool {
    is_ident_char(c) && !is_decimal_char(c)
}

fn is_ident_char(c: u8) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'$' | b':' | b'*' | b'{' | b'[')
}

fn is_space_char(c: u8) -> bool {
    matches!(c, b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r')
}
