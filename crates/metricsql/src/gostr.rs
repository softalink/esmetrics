//! Go-compatible string and number helpers (`strconv`, `unicode`, `strings.ToLower`).
use std::borrow::Cow;

use crate::unicode_tables::{LETTER, PRINT};

/// `utf8.RuneError`.
pub(crate) const RUNE_ERROR: char = '\u{fffd}';

fn in_table(table: &[(u32, u32)], c: char) -> bool {
    let r = u32::from(c);
    let i = table.partition_point(|&(_, hi)| hi < r);
    table.get(i).is_some_and(|&(lo, _)| lo <= r)
}

/// `unicode.IsLetter`.
pub(crate) fn is_letter(c: char) -> bool {
    if c.is_ascii() { c.is_ascii_alphabetic() } else { in_table(LETTER, c) }
}

/// `unicode.IsPrint` (same definition as `strconv.IsPrint`).
pub(crate) fn is_print(c: char) -> bool {
    if c.is_ascii() { (' '..='~').contains(&c) } else { in_table(PRINT, c) }
}

/// `strings.ToLower`, which applies the simple (one to one) case mapping.
pub(crate) fn to_lower(s: &str) -> Cow<'_, str> {
    if s.bytes().all(|b| b.is_ascii() && !b.is_ascii_uppercase()) {
        return Cow::Borrowed(s);
    }
    Cow::Owned(s.chars().map(|c| c.to_lowercase().next().unwrap_or(c)).collect())
}

/// Converts `s` to a string, replacing every byte which isn't valid UTF-8 by U+FFFD, as Go does
/// while iterating over the runes of a string.
pub(crate) fn to_runes(s: &[u8]) -> Cow<'_, str> {
    if let Ok(s) = std::str::from_utf8(s) {
        return Cow::Borrowed(s);
    }
    let mut dst = String::with_capacity(s.len());
    for chunk in s.utf8_chunks() {
        dst.push_str(chunk.valid());
        dst.extend(chunk.invalid().iter().map(|_| RUNE_ERROR));
    }
    Cow::Owned(dst)
}

/// Appends `strconv.Quote(s)` to `dst`.
pub(crate) fn append_quote(dst: &mut String, s: &str) {
    append_quote_bytes(dst, s.as_bytes());
}

/// [`append_quote`] for a Go string which may not be valid UTF-8.
pub(crate) fn append_quote_bytes(dst: &mut String, s: &[u8]) {
    use std::fmt::Write;
    dst.push('"');
    for chunk in s.utf8_chunks() {
        append_quoted_chars(dst, chunk.valid());
        for byte in chunk.invalid() {
            // Writing to a String cannot fail.
            let _ = write!(dst, "\\x{byte:02x}");
        }
    }
    dst.push('"');
}

fn append_quoted_chars(dst: &mut String, s: &str) {
    use std::fmt::Write;
    for c in s.chars() {
        match c {
            '"' | '\\' => {
                dst.push('\\');
                dst.push(c);
            }
            c if is_print(c) => dst.push(c),
            '\x07' => dst.push_str("\\a"),
            '\x08' => dst.push_str("\\b"),
            '\x0c' => dst.push_str("\\f"),
            '\n' => dst.push_str("\\n"),
            '\r' => dst.push_str("\\r"),
            '\t' => dst.push_str("\\t"),
            '\x0b' => dst.push_str("\\v"),
            c => {
                let r = u32::from(c);
                // Writing to a String cannot fail.
                let _ = if r < 0x20 || r == 0x7f {
                    write!(dst, "\\x{r:02x}")
                } else if r < 0x10000 {
                    write!(dst, "\\u{r:04x}")
                } else {
                    write!(dst, "\\U{r:08x}")
                };
            }
        }
    }
}

/// `strconv.Quote`, i.e. the `%q` verb for strings.
pub(crate) fn quote(s: &str) -> String {
    let mut dst = String::with_capacity(s.len() + 2);
    append_quote(&mut dst, s);
    dst
}

/// [`quote`] for a Go string which may not be valid UTF-8.
pub(crate) fn quote_bytes(s: &[u8]) -> String {
    let mut dst = String::with_capacity(s.len() + 2);
    append_quote_bytes(&mut dst, s);
    dst
}

/// `strconv.ErrSyntax`, the only error of `strconv.Unquote`.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct UnquoteError;

impl std::fmt::Display for UnquoteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("invalid syntax")
    }
}

/// `strconv.Unquote` for double-quoted and back-quoted literals. Like Go strings, the result
/// doesn't have to be valid UTF-8, e.g. for `"\xff"`.
pub(crate) fn unquote(s: &str) -> Result<Vec<u8>, UnquoteError> {
    let b = s.as_bytes();
    if b.len() < 2 || b[0] != b[b.len() - 1] {
        return Err(UnquoteError);
    }
    let body = &s[1..s.len() - 1];
    match b[0] {
        b'`' if !body.contains('`') => Ok(body.replace('\r', "").into_bytes()),
        b'"' => unquote_double(body),
        _ => Err(UnquoteError),
    }
}

fn unquote_double(body: &str) -> Result<Vec<u8>, UnquoteError> {
    if body.contains('\n') {
        return Err(UnquoteError);
    }
    let mut out = Vec::with_capacity(body.len());
    let mut chars = body.chars();
    let push = |out: &mut Vec<u8>, c: char| out.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes());
    while let Some(c) = chars.next() {
        match c {
            '"' => return Err(UnquoteError),
            '\\' => {}
            c => {
                push(&mut out, c);
                continue;
            }
        }
        let escape = chars.next().ok_or(UnquoteError)?;
        let digits = |chars: &mut std::str::Chars<'_>, n: usize, radix: u32, init: u32| {
            (0..n).try_fold(init, |v, _| {
                let d = chars.next().and_then(|c| c.to_digit(radix)).ok_or(UnquoteError)?;
                Ok(v * radix + d)
            })
        };
        match escape {
            'a' => out.push(0x07),
            'b' => out.push(0x08),
            'f' => out.push(0x0c),
            'n' => out.push(b'\n'),
            'r' => out.push(b'\r'),
            't' => out.push(b'\t'),
            'v' => out.push(0x0b),
            '\\' | '"' => push(&mut out, escape),
            'x' => out.push(digits(&mut chars, 2, 16, 0)? as u8),
            'u' | 'U' => {
                let n = if escape == 'u' { 4 } else { 8 };
                let r = digits(&mut chars, n, 16, 0)?;
                push(&mut out, char::from_u32(r).ok_or(UnquoteError)?);
            }
            '0'..='7' => {
                let first = escape.to_digit(8).unwrap_or(0);
                let v = digits(&mut chars, 2, 8, first)?;
                out.push(u8::try_from(v).map_err(|_| UnquoteError)?);
            }
            _ => return Err(UnquoteError),
        }
    }
    Ok(out)
}

/// Appends `strconv.AppendFloat(dst, f, 'g', -1, 64)`.
pub(crate) fn append_float(dst: &mut String, f: f64) {
    use std::fmt::Write;
    if f.is_nan() {
        dst.push_str("NaN");
        return;
    }
    if f.is_infinite() {
        dst.push_str(if f > 0.0 { "+Inf" } else { "-Inf" });
        return;
    }
    // `{:e}` yields the shortest round-tripping digits, like Go's precision -1.
    let sci = format!("{f:e}");
    let (mantissa, exp) = sci.split_once('e').unwrap_or((&sci, "0"));
    let exp: i32 = exp.parse().unwrap_or(0);
    // Go switches to the exponent form with `eprec = 6` for the shortest representation.
    // Writing to a String cannot fail.
    let _ = if (-4..6).contains(&exp) {
        write!(dst, "{f}")
    } else {
        let sign = if exp < 0 { '-' } else { '+' };
        write!(dst, "{mantissa}e{sign}{:02}", exp.unsigned_abs())
    };
}

/// The error of `strconv.ParseFloat`, `ParseInt` and `Atoi`.
#[derive(Debug)]
pub(crate) struct NumError {
    func: &'static str,
    num: String,
    out_of_range: bool,
}

impl std::fmt::Display for NumError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let what = if self.out_of_range { "value out of range" } else { "invalid syntax" };
        write!(f, "strconv.{}: parsing {}: {what}", self.func, quote(&self.num))
    }
}

fn num_error(func: &'static str, num: &str, out_of_range: bool) -> NumError {
    NumError { func, num: num.to_owned(), out_of_range }
}

/// Go's `underscoreOK`: underscores may only separate digits, or a base prefix and a digit.
fn underscore_ok(s: &str) -> bool {
    let mut b = s.as_bytes();
    if let [b'-' | b'+', rest @ ..] = b {
        b = rest;
    }
    let mut saw = b'^';
    let mut hex = false;
    if b.len() >= 2 && b[0] == b'0' && matches!(b[1].to_ascii_lowercase(), b'b' | b'o' | b'x') {
        hex = b[1].eq_ignore_ascii_case(&b'x');
        saw = b'0';
        b = &b[2..];
    }
    for &c in b {
        if c.is_ascii_digit() || hex && c.is_ascii_hexdigit() {
            saw = b'0';
        } else if c == b'_' {
            if saw != b'0' {
                return false;
            }
            saw = b'_';
        } else {
            if saw == b'_' {
                return false;
            }
            saw = b'!';
        }
    }
    saw != b'_'
}

/// `strconv.ParseInt(s, 0, 64)`.
pub(crate) fn parse_int_base0(s: &str) -> Result<i64, NumError> {
    let err = |range| num_error("ParseInt", s, range);
    let (neg, mut digits) = match s.as_bytes().first() {
        Some(b'+') => (false, &s[1..]),
        Some(b'-') => (true, &s[1..]),
        _ => (false, s),
    };
    let mut radix = 10;
    if let [b'0', rest @ ..] = digits.as_bytes() {
        let (r, skip) = match rest.first().map(u8::to_ascii_lowercase) {
            Some(b'b') if rest.len() > 1 => (2, 2),
            Some(b'o') if rest.len() > 1 => (8, 2),
            Some(b'x') if rest.len() > 1 => (16, 2),
            _ => (8, 1),
        };
        (radix, digits) = (r, &digits[skip..]);
    }
    let mut n: u64 = 0;
    let mut overflow = false;
    for c in digits.chars() {
        if c == '_' {
            continue;
        }
        let d = u64::from(c.to_digit(radix).ok_or_else(|| err(false))?);
        match n.checked_mul(u64::from(radix)).and_then(|n| n.checked_add(d)) {
            Some(v) => n = v,
            None => overflow = true,
        }
    }
    if s.is_empty() || s.contains('_') && !underscore_ok(s) {
        return Err(err(false));
    }
    let v = if neg { 0i64.checked_sub_unsigned(n) } else { i64::try_from(n).ok() };
    match v {
        Some(v) if !overflow => Ok(v),
        _ => Err(err(true)),
    }
}

/// `strconv.Atoi`.
pub(crate) fn atoi(s: &str) -> Result<i64, NumError> {
    s.parse().map_err(|e: std::num::ParseIntError| {
        use std::num::IntErrorKind::{NegOverflow, PosOverflow};
        num_error("Atoi", s, matches!(e.kind(), PosOverflow | NegOverflow))
    })
}

/// `strconv.ParseFloat(s, 64)`: unlike `str::parse` it takes hex floats and digit separators,
/// and fails on overflow.
pub(crate) fn parse_float(s: &str) -> Result<f64, NumError> {
    let syntax = || num_error("ParseFloat", s, false);
    let unsigned = s.strip_prefix(['+', '-']).unwrap_or(s);
    let is_special = ["inf", "infinity", "nan"].iter().any(|w| unsigned.eq_ignore_ascii_case(w));
    if is_special {
        // Go rejects a signed NaN.
        if unsigned.len() != s.len() && unsigned.eq_ignore_ascii_case("nan") {
            return Err(syntax());
        }
        return s.parse().map_err(|_| syntax());
    }
    if s.contains('_') && !underscore_ok(s) {
        return Err(syntax());
    }
    let clean: Cow<'_, str> = if s.contains('_') { Cow::Owned(s.replace('_', "")) } else { Cow::Borrowed(s) };
    let unsigned = clean.strip_prefix(['+', '-']).unwrap_or(&clean);
    let v = if unsigned.starts_with("0x") || unsigned.starts_with("0X") {
        let v = parse_hex_float(&unsigned[2..]).ok_or_else(syntax)?;
        if clean.starts_with('-') { -v } else { v }
    } else {
        // Rust also accepts words such as "infinity", which were handled above.
        if !unsigned.starts_with(|c: char| c.is_ascii_digit() || c == '.') {
            return Err(syntax());
        }
        clean.parse().map_err(|_| syntax())?
    };
    if v.is_infinite() {
        return Err(num_error("ParseFloat", s, true));
    }
    Ok(v)
}

/// Parses the part of a hex float after `0x`: `mantissa p exponent`, the exponent being mandatory.
fn parse_hex_float(s: &str) -> Option<f64> {
    let (mantissa, exp) = s.split_once(['p', 'P'])?;
    let exp_digits = exp.strip_prefix(['+', '-']).unwrap_or(exp);
    if exp_digits.is_empty() || !exp_digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    // Saturate like Go, which caps huge exponents.
    let magnitude = exp_digits.bytes().fold(0i64, |v, b| (v * 10 + i64::from(b - b'0')).min(1 << 20));
    let mut exp2 = if exp.starts_with('-') { -magnitude } else { magnitude };
    let (mut m, mut sticky, mut seen_dot, mut seen_digit) = (0u64, false, false, false);
    for c in mantissa.chars() {
        if c == '.' && !seen_dot {
            seen_dot = true;
            continue;
        }
        let d = u64::from(c.to_digit(16)?);
        seen_digit = true;
        if m >> 60 == 0 {
            m = m << 4 | d;
            exp2 -= if seen_dot { 4 } else { 0 };
        } else {
            sticky |= d != 0;
            exp2 += if seen_dot { 0 } else { 4 };
        }
    }
    if !seen_digit {
        return None;
    }
    // Folding the dropped bits into the lowest one keeps the int to float rounding correct.
    let m = m | u64::from(sticky);
    // Two steps avoid overflowing the intermediate power for tiny or huge values.
    let exp2 = exp2.clamp(-2200, 2200) as i32;
    Some(m as f64 * 2f64.powi(exp2 / 2) * 2f64.powi(exp2 - exp2 / 2))
}

/// Go's `int64(f)` on amd64: out of range values and NaN become `i64::MIN`.
pub(crate) fn float_to_i64(f: f64) -> i64 {
    if f >= -(2f64.powi(63)) && f < 2f64.powi(63) { f as i64 } else { i64::MIN }
}
