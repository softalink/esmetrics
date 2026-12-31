//! Parsing of timestamps, see
//! <https://docs.victoriametrics.com/victoriametrics/single-server-victoriametrics/#timestamp-formats>.
use anyhow::{Result, anyhow};

use super::civil;
use super::{get_local_timezone_offset_nsecs, parse_duration};

/// Parses `s` and returns the Unix timestamp in milliseconds.
pub fn parse_time_msec(s: &str) -> Result<i64> {
    let nsecs = parse_time_at(s, esm_runtime::clock::now_nanos())?;
    Ok((nsecs as f64 / 1e6).round() as i64)
}

/// Parses `s`, assuming the given current timestamp, and returns Unix nanoseconds.
///
/// The local timezone is used if `s` doesn't contain timezone information.
pub fn parse_time_at(s_orig: &str, current_timestamp: i64) -> Result<i64> {
    if s_orig == "now" {
        return Ok(current_timestamp);
    }
    let mut s = s_orig;
    let mut tz_offset: i64 = 0;
    if s_orig.len() > 6 {
        // Try parsing the timezone offset.
        let b = s_orig.as_bytes();
        let tz = &b[b.len() - 6..];
        if (tz[0] == b'-' || tz[0] == b'+') && tz[3] == b':' {
            let two_digits = |d: &[u8], what: &str| -> Result<i64> {
                if !d.iter().all(u8::is_ascii_digit) {
                    let tz = String::from_utf8_lossy(tz);
                    return Err(anyhow!("cannot parse {what} from timezone offset {tz:?}"));
                }
                Ok(d.iter().fold(0, |v, &c| v * 10 + i64::from(c - b'0')))
            };
            let hour = two_digits(&tz[1..3], "hour")?;
            let minute = two_digits(&tz[4..], "minute")?;
            tz_offset = (hour * 3600 + minute * 60) * 1_000_000_000;
            if tz[0] == b'+' {
                tz_offset = -tz_offset;
            }
            // The offset is ASCII, so it starts at a char boundary.
            s = &s_orig[..s_orig.len() - 6];
        } else if let Some(prefix) = s.strip_suffix('Z') {
            s = prefix;
        } else {
            tz_offset = -get_local_timezone_offset_nsecs();
        }
    }
    let s = s.strip_suffix('Z').unwrap_or(s);
    let b = s.as_bytes();
    if b.last().is_some_and(|&c| c > b'9' || b[0] == b'-') || s.starts_with("now") {
        // A duration relative to the current time.
        let d = parse_duration(s.strip_prefix("now").unwrap_or(s))?;
        return Ok(sub_int64_no_overflow(current_timestamp, d.saturating_abs()));
    }
    let utc = |fields| civil::parse(s, fields, false).map(|nsec| sub_int64_no_overflow(nsec, -tz_offset));
    if s.len() == 4 {
        return utc(1); // YYYY
    }
    if !s_orig.contains('-') {
        return try_parse_unix_timestamp(s_orig).ok_or_else(|| anyhow!("cannot parse numeric timestamp {s_orig:?}"));
    }
    match s.len() {
        7 => utc(2),                                    // YYYY-MM
        10 => utc(3),                                   // YYYY-MM-DD
        13 => utc(4),                                   // YYYY-MM-DDTHH
        16 => utc(5),                                   // YYYY-MM-DDTHH:MM
        19 => utc(6),                                   // YYYY-MM-DDTHH:MM:SS
        _ => civil::parse(s_orig, civil::FIELDS, true), // RFC 3339
    }
}

fn sub_int64_no_overflow(a: i64, b: i64) -> i64 {
    a.saturating_sub(b)
}

/// Parses `s` as a unix timestamp in seconds, milliseconds, microseconds or nanoseconds and returns
/// nanoseconds. Integer, fractional (`1234567890.123`) and scientific (`1.23456789e9`) forms are
/// supported.
pub fn try_parse_unix_timestamp(s: &str) -> Option<i64> {
    if let Some(exp_idx) = s.find('e').or_else(|| s.find('E')) {
        let decimal_exp = try_parse_int64(&s[exp_idx + 1..])?;
        return try_parse_scientific(&s[..exp_idx], decimal_exp);
    }
    match s.split_once('.') {
        None => Some(to_nanoseconds(try_parse_int64(s)?)),
        Some((int, frac)) => try_parse_fractional(int, frac),
    }
}

fn try_parse_scientific(s: &str, decimal_exp: i64) -> Option<i64> {
    // Negative exponents on a fractional mantissa are intentionally not supported.
    if decimal_exp < 0 {
        return None;
    }
    let Some((int, frac)) = s.split_once('.') else {
        let n = multiply_by_decimal_exp(try_parse_int64(s)?, decimal_exp)?;
        return Some(to_nanoseconds(n));
    };
    if decimal_exp >= frac.len() as i64 {
        // The exponent shifts the decimal point past every fractional digit.
        let n = try_parse_decimal_mantissa(int, frac)?;
        let n = multiply_by_decimal_exp(n, decimal_exp - frac.len() as i64)?;
        return Some(to_nanoseconds(n));
    }
    // The exponent leaves fractional digits, e.g. 1.784144612388E9 == 1784144612.388
    if decimal_exp >= DECIMAL_MULTIPLIERS.len() as i64 {
        return None;
    }
    let (head, tail) = frac.as_bytes().split_at(decimal_exp as usize);
    let int = format!("{int}{}", std::str::from_utf8(head).ok()?);
    try_parse_fractional(&int, std::str::from_utf8(tail).ok()?)
}

fn try_parse_decimal_mantissa(int: &str, frac: &str) -> Option<i64> {
    let num = multiply_by_decimal_exp(try_parse_int64(int)?, frac.len() as i64)?;
    let frac = try_parse_int64(frac)?;
    if num >= 0 { num.checked_add(frac) } else { num.checked_sub(frac) }
}

fn try_parse_fractional(int: &str, frac: &str) -> Option<i64> {
    let n = try_parse_int64(int)?;
    let is_negative = n < 0 || n == 0 && int.starts_with('-');

    let (multiplier, max_frac_digits) = multiplier(n);
    // Truncate the fractional digits according to the unit precision.
    let mut frac = frac.as_bytes();
    if frac.len() > max_frac_digits {
        if !frac[max_frac_digits..].iter().all(u8::is_ascii_digit) {
            return None;
        }
        frac = &frac[..max_frac_digits];
    }
    // Go multiplies with wrapping here.
    let n = n.wrapping_mul(multiplier);
    if frac.is_empty() {
        return Some(n);
    }

    let digits = frac.len();
    let frac = try_parse_int64(std::str::from_utf8(frac).ok()?)?;
    let scale = *DECIMAL_MULTIPLIERS.get(digits)?;
    let frac = frac.wrapping_mul(multiplier / scale);

    if is_negative { n.checked_sub(frac) } else { n.checked_add(frac) }
}

fn multiply_by_decimal_exp(n: i64, decimal_exp: i64) -> Option<i64> {
    let m = *DECIMAL_MULTIPLIERS.get(usize::try_from(decimal_exp).ok()?)?;
    if decimal_exp == 0 {
        return Some(n);
    }
    n.checked_mul(m)
}

/// Index 0 is unused.
const DECIMAL_MULTIPLIERS: [i64; 19] = {
    let mut a = [0; 19];
    let mut i = 1;
    while i < a.len() {
        a[i] = 10i64.pow(i as u32);
        i += 1;
    }
    a
};

const MAX_VALID_SECOND: i64 = i64::MAX / 1_000_000_000;
const MAX_VALID_MILLI: i64 = i64::MAX / 1_000_000;
const MAX_VALID_MICRO: i64 = i64::MAX / 1_000;
const MIN_VALID_SECOND: i64 = i64::MIN / 1_000_000_000;
const MIN_VALID_MILLI: i64 = i64::MIN / 1_000_000;
const MIN_VALID_MICRO: i64 = i64::MIN / 1_000;

fn to_nanoseconds(n: i64) -> i64 {
    n * multiplier(n).0
}

/// Returns the factor to nanoseconds and the number of meaningful fractional digits for `n`.
fn multiplier(n: i64) -> (i64, usize) {
    if (MIN_VALID_SECOND..=MAX_VALID_SECOND).contains(&n) {
        (1_000_000_000, 9)
    } else if (MIN_VALID_MILLI..=MAX_VALID_MILLI).contains(&n) {
        (1_000_000, 6)
    } else if (MIN_VALID_MICRO..=MAX_VALID_MICRO).contains(&n) {
        (1_000, 3)
    } else {
        (1, 0)
    }
}

fn try_parse_int64(s: &str) -> Option<i64> {
    s.parse().ok()
}

#[cfg(test)]
mod tests;
