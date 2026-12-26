//! Duration literals (`lexer.go`).
use anyhow::{Result, anyhow};

use crate::gostr::{float_to_i64, parse_float, quote, to_lower};

const INTERVAL: &str = "$__interval";

pub(crate) fn is_positive_duration(s: &str) -> bool {
    s == INTERVAL || scan_duration(s) == Some(s.len())
}

/// Returns positive duration in milliseconds for the given `s` and the given `step`.
///
/// Duration in `s` may be combined, i.e. `2h5m` or `2h-5m`.
///
/// Error is returned if the duration in `s` is negative.
pub fn positive_duration_value(s: &str, step: i64) -> Result<i64> {
    let d = duration_value(s, step)?;
    if d < 0 {
        return Err(anyhow!("duration cannot be negative; got {}", quote(s)));
    }
    Ok(d)
}

/// Returns the duration in milliseconds for the given `s` and the given `step`.
///
/// Duration in `s` may be combined, i.e. `2h5m`, `-2h5m` or `2h-5m`.
///
/// The returned duration value can be negative.
pub fn duration_value(s: &str, step: i64) -> Result<i64> {
    let Some(&last) = s.as_bytes().last() else {
        return Err(anyhow!("duration cannot be empty"));
    };
    if last.is_ascii_digit() || last == b'.' {
        // Try parsing floating-point duration
        if let Ok(d) = parse_float(s) {
            // Convert the duration to milliseconds.
            return Ok(float_to_i64(d * 1000.0));
        }
    }
    let mut is_minus = false;
    let mut d = 0.0;
    let mut s = s;
    while !s.is_empty() {
        let Some(n) = scan_single_duration(s, true) else {
            return Err(anyhow!("cannot parse duration {}", quote(s)));
        };
        let mut local = parse_single_duration(&s[..n], step)?;
        s = &s[n..];
        if is_minus && local > 0.0 {
            local = -local;
        }
        d += local;
        if local < 0.0 {
            is_minus = true;
        }
    }
    // Truncate too big and too small durations, which `as` does by saturating.
    // See https://github.com/VictoriaMetrics/VictoriaMetrics/issues/8447
    Ok(d as i64)
}

fn parse_single_duration(s: &str, step: i64) -> Result<f64> {
    if s == INTERVAL {
        return Ok(step as f64);
    }
    let s = to_lower(s);
    let mut chars = s.chars();
    chars.next_back();
    let num = chars.as_str();
    // Strip trailing m if the duration is in ms
    let num = num.strip_suffix('m').unwrap_or(num);
    let f = parse_float(num).map_err(|e| anyhow!("cannot parse duration {}: {e}", quote(&s)))?;
    let mp = match &s[num.len()..] {
        "ms" => 1.0,
        "s" => 1000.0,
        "m" => 60.0 * 1000.0,
        "h" => 60.0 * 60.0 * 1000.0,
        "d" => 24.0 * 60.0 * 60.0 * 1000.0,
        "w" => 7.0 * 24.0 * 60.0 * 60.0 * 1000.0,
        "y" => 365.0 * 24.0 * 60.0 * 60.0 * 1000.0,
        "i" => step as f64,
        _ => return Err(anyhow!("invalid duration suffix in {}", quote(&s))),
    };
    Ok(mp * f)
}

/// Scans a duration, which must start with a positive number.
///
/// I.e. `123h`, `3h5m` or `3.4d-35.66s`
pub(crate) fn scan_duration(s: &str) -> Option<usize> {
    // The first part must be non-negative
    let mut i = scan_single_duration(s, false)?;
    // Other parts may be negative
    while let Some(n) = scan_single_duration(&s[i..], true) {
        i += n;
    }
    Some(i)
}

fn scan_single_duration(s: &str, can_be_negative: bool) -> Option<usize> {
    let b = s.as_bytes();
    if b.is_empty() {
        return None;
    }
    let mut i = usize::from(b[0] == b'-' && can_be_negative);
    if &b[i..] == INTERVAL.as_bytes() {
        return Some(i + INTERVAL.len());
    }
    let digits = |i: &mut usize| {
        while *i < b.len() && b[*i].is_ascii_digit() {
            *i += 1;
        }
    };
    digits(&mut i);
    // As in Go, a lone minus sign passes here and is rejected by the suffix check.
    if i == 0 || i == b.len() {
        return None;
    }
    if b[i] == b'.' {
        i += 1;
        digits(&mut i);
        if i == b.len() {
            return None;
        }
    }
    match b[i].to_ascii_lowercase() {
        b'm' => {
            match b.get(i + 1).map(u8::to_ascii_lowercase) {
                // duration in ms
                Some(b's') => return Some(i + 2),
                // This is not a duration, but Mi or MB suffix.
                // See parse_positive_number() and https://github.com/VictoriaMetrics/VictoriaMetrics/issues/3664
                Some(b'i' | b'b') => return None,
                _ => {}
            }
            // Allow small m for durtion in minutes. Big M means 1e6.
            (b[i] == b'm').then_some(i + 1)
        }
        b's' | b'h' | b'd' | b'w' | b'y' | b'i' => Some(i + 1),
        _ => None,
    }
}
