//! Positive number literals (`lexer.go`).
use anyhow::{Result, anyhow};

use crate::gostr::{parse_float, parse_int_base0, quote, to_lower};

/// Suffixes in the order they are tried. The longer spellings come first.
const MULTIPLIERS: [(&str, f64); 16] = [
    ("kib", 1024.0),
    ("ki", 1024.0),
    ("kb", 1000.0),
    ("k", 1000.0),
    ("mib", 1048576.0),
    ("mi", 1048576.0),
    ("mb", 1e6),
    ("m", 1e6),
    ("gib", 1073741824.0),
    ("gi", 1073741824.0),
    ("gb", 1e9),
    ("g", 1e9),
    ("tib", 1099511627776.0),
    ("ti", 1099511627776.0),
    ("tb", 1e12),
    ("t", 1e12),
];

pub(crate) fn parse_positive_number(s: &str) -> Result<f64> {
    if is_special_integer_prefix(s) {
        if let Ok(n) = parse_int_base0(s) {
            return Ok(n as f64);
        }
        // Fall back to float parser for Prometheus compatibility.
        // See https://github.com/VictoriaMetrics/VictoriaMetrics/issues/11621
        return parse_float(s).map_err(|e| anyhow!("{e}"));
    }
    let s = to_lower(s);
    let (num, m) =
        MULTIPLIERS.iter().find_map(|&(suffix, m)| s.strip_suffix(suffix).map(|num| (num, m))).unwrap_or((&s, 1.0));
    let v = parse_float(num).map_err(|e| anyhow!("{e}"))?;
    Ok(v * m)
}

pub(crate) fn scan_positive_number(s: &str) -> Result<&str> {
    let b = s.as_bytes();
    let at = |i: usize| b.get(i).copied().unwrap_or(0);
    let digits_end = |mut i: usize| {
        while i < b.len() && (b[i].is_ascii_digit() || b[i] == b'_') {
            i += 1;
        }
        i
    };
    // Scan integer part. It may be empty if fractional part exists.
    let (skip, is_hex) = scan_special_integer_prefix(s);
    let mut i = skip;
    if is_hex {
        // Scan integer hex number
        while i < b.len() && b[i].is_ascii_hexdigit() {
            i += 1;
        }
        return Ok(&s[..i]);
    }
    i = digits_end(i);

    if i == b.len() {
        if i == 0 {
            return Err(anyhow!("number cannot be empty"));
        }
        return Ok(s);
    }
    let len = scan_num_multiplier(&s[i..]);
    if len > 0 {
        return Ok(&s[..i + len]);
    }
    if !matches!(at(i), b'.' | b'e' | b'E') {
        if i == 0 {
            return Err(anyhow!("missing positive number"));
        }
        return Ok(&s[..i]);
    }

    if at(i) == b'.' {
        // Scan fractional part. It cannot be empty.
        i = digits_end(i + 1);
        if i == b.len() {
            return Ok(s);
        }
    }
    let len = scan_num_multiplier(&s[i..]);
    if len > 0 {
        return Ok(&s[..i + len]);
    }

    if !matches!(at(i), b'e' | b'E') {
        return Ok(&s[..i]);
    }
    i += 1;

    // Scan exponent part.
    if i == b.len() {
        return Err(anyhow!("missing exponent part in {}", quote(s)));
    }
    if matches!(at(i), b'-' | b'+') {
        i += 1;
    }
    let mut j = i;
    while j < b.len() && b[j].is_ascii_digit() {
        j += 1;
    }
    if j == i {
        return Err(anyhow!("missing exponent part in {}", quote(s)));
    }
    Ok(&s[..j])
}

/// Returns the length of the multiplier suffix at the start of `s`, or 0.
pub(crate) fn scan_num_multiplier(s: &str) -> usize {
    let b = s.as_bytes();
    MULTIPLIERS
        .iter()
        .find(|(suffix, _)| b.get(..suffix.len()).is_some_and(|p| p.eq_ignore_ascii_case(suffix.as_bytes())))
        .map_or(0, |(suffix, _)| suffix.len())
}

pub(crate) fn is_positive_number_prefix(s: &str) -> bool {
    // The second form matches numbers such as .234
    matches!(s.as_bytes(), [b'0'..=b'9', ..] | [b'.', b'0'..=b'9', ..])
}

pub(crate) fn is_special_integer_prefix(s: &str) -> bool {
    scan_special_integer_prefix(s).0 > 0
}

/// Returns the number of prefix chars to skip and whether the number is hexadecimal.
fn scan_special_integer_prefix(s: &str) -> (usize, bool) {
    match s.as_bytes() {
        // octal number: 0123
        [b'0', b'0'..=b'9', ..] => (1, false),
        [b'0', b'x' | b'X', ..] => (2, true),
        // 0o or 0b prefix
        [b'0', b'o' | b'O' | b'b' | b'B', ..] => (2, false),
        _ => (0, false),
    }
}
