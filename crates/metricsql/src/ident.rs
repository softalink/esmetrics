//! Identifier scanning and (un)escaping (`lexer.go`).
use std::borrow::Cow;

use crate::gostr::{RUNE_ERROR, is_letter, is_print};

/// Returns the identifier at the start of `s`. [`is_ident_prefix`] must hold for `s`.
pub(crate) fn scan_ident(s: &str) -> &str {
    let mut i = 0;
    while let Some(c) = s[i..].chars().next() {
        if i == 0 && is_first_ident_char(c) || i > 0 && is_ident_char(c) {
            i += c.len_utf8();
            continue;
        }
        if c != '\\' {
            break;
        }
        let (r, n) = decode_escape_sequence(&s[i + 1..]);
        if r == RUNE_ERROR {
            // Invalid escape sequence
            break;
        }
        i += 1 + n;
    }
    debug_assert!(i > 0, "BUG: scan_ident called without is_ident_prefix");
    &s[..i]
}

pub(crate) fn unescape_ident(s: &str) -> Cow<'_, str> {
    let Some(mut n) = s.find('\\') else {
        return Cow::Borrowed(s);
    };
    let mut dst = String::with_capacity(s.len());
    let mut s = s;
    loop {
        dst.push_str(&s[..n]);
        s = &s[n + 1..];
        let (r, size) = decode_escape_sequence(s);
        if r == RUNE_ERROR {
            // Cannot decode escape sequence. Put it in the output as is
            dst.push('\\');
        } else {
            dst.push(r);
            s = &s[size..];
        }
        match s.find('\\') {
            Some(next) => n = next,
            None => {
                dst.push_str(s);
                return Cow::Owned(dst);
            }
        }
    }
}

pub(crate) fn has_escaped_chars(s: &str) -> bool {
    s.chars().enumerate().any(|(i, c)| i == 0 && !is_first_ident_char(c) || i > 0 && !is_ident_char(c))
}

pub(crate) fn append_quoted_ident(dst: &mut String, s: &str) {
    dst.push('"');
    for c in s.chars() {
        if c == '"' || c == '\\' {
            dst.push('\\');
        }
        dst.push(c);
    }
    dst.push('"');
}

pub(crate) fn append_escaped_ident(dst: &mut String, s: &str) {
    for (i, c) in s.chars().enumerate() {
        if i == 0 && is_first_ident_char(c) || i > 0 && is_ident_char(c) {
            dst.push(c);
        } else {
            append_escape_sequence(dst, c);
        }
    }
}

pub(crate) fn if_escaped_chars_append_quoted_ident(dst: &mut String, s: &str) {
    if has_escaped_chars(s) {
        append_quoted_ident(dst, s);
    } else {
        append_escaped_ident(dst, s);
    }
}

pub(crate) fn is_ident_prefix(s: &str) -> bool {
    let mut chars = s.chars();
    match chars.next() {
        Some('\\') => decode_escape_sequence(chars.as_str()).0 != RUNE_ERROR,
        Some(c) => is_first_ident_char(c),
        None => false,
    }
}

fn is_first_ident_char(c: char) -> bool {
    is_letter(c) || c == '_' || c == ':'
}

fn is_ident_char(c: char) -> bool {
    is_first_ident_char(c) || c.is_ascii_digit() || c == '.'
}

fn append_escape_sequence(dst: &mut String, c: char) {
    use std::fmt::Write;
    dst.push('\\');
    if is_print(c) {
        dst.push(c);
        return;
    }
    // hex-encode non-printable chars
    let r = u32::from(c);
    // Writing to a String cannot fail. Like Go, only the low 16 bits are written.
    let _ = if r < 256 { write!(dst, "x{r:02x}") } else { write!(dst, "u{:04x}", r & 0xffff) };
}

/// Decodes the escape sequence following a backslash and returns the char with its encoded length.
fn decode_escape_sequence(s: &str) -> (char, usize) {
    let hex = |digits: usize| -> Option<u32> {
        let h = s.as_bytes().get(1..=digits)?;
        h.iter().try_fold(0, |v, &b| Some(v * 16 + char::from(b).to_digit(16)?))
    };
    match s.chars().next() {
        Some('x' | 'X') => match hex(2).and_then(char::from_u32) {
            Some(r) => (r, 3),
            None => (RUNE_ERROR, 0),
        },
        // Go keeps surrogates as runes and they end up as U+FFFD once appended to a string.
        Some('u' | 'U') => match hex(4) {
            Some(r) => (char::from_u32(r).unwrap_or(RUNE_ERROR), 5),
            None => (RUNE_ERROR, 0),
        },
        Some(c) if is_print(c) => (c, c.len_utf8()),
        // Improperly escaped non-printable char
        _ => (RUNE_ERROR, 0),
    }
}
