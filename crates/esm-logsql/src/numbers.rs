//! Parsing and printing of the number formats of `values_encoder.go`.
use esm_runtime::gofmt::quote;
use esm_util::timeutil::get_local_timezone_offset_nsecs;

use crate::Result;
use crate::quote::is_number_prefix;

pub(crate) const NSECS_PER_MICROSECOND: i64 = 1_000;
pub(crate) const NSECS_PER_MILLISECOND: i64 = 1_000_000;
pub(crate) const NSECS_PER_SECOND: i64 = 1_000_000_000;
pub(crate) const NSECS_PER_MINUTE: i64 = 60 * NSECS_PER_SECOND;
pub(crate) const NSECS_PER_HOUR: i64 = 60 * NSECS_PER_MINUTE;
pub(crate) const NSECS_PER_DAY: i64 = 24 * NSECS_PER_HOUR;
pub(crate) const NSECS_PER_WEEK: i64 = 7 * NSECS_PER_DAY;
const NSECS_PER_YEAR: i64 = 365 * NSECS_PER_DAY;

/// `SubInt64NoOverflow`: clamped `a - b`, where the extreme values of `a` are infinite.
pub(crate) fn sub_no_overflow(a: i64, b: i64) -> i64 {
    if (b >= 0 && a == i64::MAX) || (b < 0 && a == i64::MIN) {
        return a;
    }
    a.saturating_sub(b)
}

fn add_no_overflow(n: i64, f: f64) -> i64 {
    // Go's conversion of values which don't fit gives the minimum.
    let x = if f.is_finite() && (-9.3e18..9.223_372_036_854_775e18).contains(&f) { f as i64 } else { i64::MIN };
    if n < 0 || x < 0 { i64::MAX } else { n.checked_add(x).unwrap_or(i64::MAX) }
}

pub(crate) fn try_parse_uint64(s: &str) -> Option<u64> {
    if s.is_empty() || s.len() > "18_446_744_073_709_551_615".len() || (s.len() > 1 && s.starts_with('0')) {
        return None;
    }
    s.bytes().filter(|b| *b != b'_').try_fold(0u64, |n, b| {
        let d = b.is_ascii_digit().then(|| u64::from(b - b'0'))?;
        n.checked_mul(10)?.checked_add(d)
    })
}

fn try_parse_date_uint64(s: &str) -> Option<u64> {
    let b = s.as_bytes();
    match b {
        // Go doesn't check the second digit here.
        [a, c] if a.is_ascii_digit() => Some(10 * u64::from(a - b'0') + u64::from(c.wrapping_sub(b'0'))),
        _ if b.is_empty() || b.len() > 9 || !b.iter().all(u8::is_ascii_digit) => None,
        _ => s.parse().ok(),
    }
}

/// Splits off the leading digits, dots and underscores.
fn split_float_prefix(s: &str) -> Option<(f64, &str)> {
    let n = s.find(|c: char| !(c.is_ascii_digit() || c == '.' || c == '_')).unwrap_or(s.len());
    Some((try_parse_float64(&s[..n])?, &s[n..]))
}

pub(crate) fn try_parse_float64(s: &str) -> Option<f64> {
    if s.is_empty() || s.len() > "-18_446_744_073_709_551_615".len() {
        return None;
    }
    let (minus, s) = s.strip_prefix('-').map_or((false, s), |s| (true, s));
    let sign = |f: f64| if minus { -f } else { f };
    let Some((int, frac)) = s.split_once('.') else { return Some(sign(try_parse_uint64(s)? as f64)) };
    if int.is_empty() || frac.is_empty() {
        return None;
    }
    let int = try_parse_uint64(int)? as f64;
    // Leading zeros are rejected by `try_parse_uint64`.
    let digits = frac.trim_start_matches('0');
    let digits = if digits.is_empty() { "0" } else { digits };
    let digits = try_parse_uint64(digits)? as f64;
    let exp = frac.bytes().filter(|b| *b == b'_').count() as i32 - frac.len() as i32;
    let p10: f64 = format!("1e{exp}").parse().ok()?;
    Some(sign(digits.mul_add(p10, int)))
}

pub(crate) fn try_parse_bytes(s: &str) -> Option<i64> {
    const UNITS: [(&str, f64); 17] = [
        ("KiB", 1024.0),
        ("MiB", 1_048_576.0),
        ("GiB", 1_073_741_824.0),
        ("TiB", 1_099_511_627_776.0),
        ("Ki", 1024.0),
        ("Mi", 1_048_576.0),
        ("Gi", 1_073_741_824.0),
        ("Ti", 1_099_511_627_776.0),
        ("KB", 1e3),
        ("MB", 1e6),
        ("GB", 1e9),
        ("TB", 1e12),
        ("B", 1.0),
        ("K", 1e3),
        ("M", 1e6),
        ("G", 1e9),
        ("T", 1e12),
    ];
    if s.is_empty() {
        return None;
    }
    let (minus, mut s) = s.strip_prefix('-').map_or((false, s), |s| (true, s));
    let mut n = 0;
    while !s.is_empty() {
        let (f, tail) = split_float_prefix(s)?;
        if tail.is_empty() {
            // Floating-point numbers need a suffix.
            if f.fract() != 0.0 {
                return None;
            }
            n = add_no_overflow(n, f);
            break;
        }
        // An unknown suffix makes the next iteration fail.
        s = tail;
        if let Some((rest, unit)) = UNITS.iter().find_map(|(name, unit)| Some((tail.strip_prefix(name)?, unit))) {
            n = add_no_overflow(n, f * unit);
            s = rest;
        }
    }
    Some(if minus { -n } else { n })
}

/// A duration in nanoseconds.
pub(crate) fn try_parse_duration(s: &str) -> Option<i64> {
    const UNITS: [(&str, i64); 9] = [
        ("µs", NSECS_PER_MICROSECOND),
        ("ms", NSECS_PER_MILLISECOND),
        ("ns", 1),
        ("y", NSECS_PER_YEAR),
        ("w", NSECS_PER_WEEK),
        ("d", NSECS_PER_DAY),
        ("h", NSECS_PER_HOUR),
        ("m", NSECS_PER_MINUTE),
        ("s", NSECS_PER_SECOND),
    ];
    if s.is_empty() {
        return None;
    }
    let (minus, mut s) = s.strip_prefix('-').map_or((false, s), |s| (true, s));
    let mut nsecs = 0;
    while !s.is_empty() {
        let (f, tail) = split_float_prefix(s)?;
        let (rest, unit) = UNITS.iter().find_map(|(name, unit)| Some((tail.strip_prefix(name)?, *unit)))?;
        nsecs = add_no_overflow(nsecs, f * unit as f64);
        s = rest;
    }
    Some(if minus { -nsecs } else { nsecs })
}

pub(crate) fn duration_string(mut nsecs: i64) -> String {
    if nsecs == 0 {
        return "0".to_owned();
    }
    let mut out = String::new();
    if nsecs < 0 {
        out.push('-');
        nsecs = nsecs.wrapping_neg();
    }
    let has_seconds = nsecs >= NSECS_PER_SECOND;
    for (unit, name) in [(NSECS_PER_WEEK, "w"), (NSECS_PER_DAY, "d"), (NSECS_PER_HOUR, "h"), (NSECS_PER_MINUTE, "m")] {
        if nsecs >= unit {
            out.push_str(&format!("{}{name}", nsecs / unit));
            nsecs %= unit;
        }
    }
    if nsecs >= NSECS_PER_SECOND && has_seconds {
        out.push_str(&format!("{}s", nsecs as f64 / NSECS_PER_SECOND as f64));
        return out;
    }
    for (unit, name) in [(NSECS_PER_MILLISECOND, "ms"), (NSECS_PER_MICROSECOND, "µs"), (1, "ns")] {
        if nsecs >= unit {
            out.push_str(&format!("{}{name}", nsecs / unit));
            nsecs %= unit;
        }
    }
    out
}

pub(crate) fn try_parse_ipv4(s: &str) -> Option<u32> {
    if !(7..=15).contains(&s.len()) {
        return None;
    }
    let octets: Vec<&str> = s.split('.').collect();
    if octets.len() != 4 {
        return None;
    }
    octets.iter().enumerate().try_fold(0u32, |ip, (i, octet)| {
        if i < 3 && !(1..=3).contains(&octet.len()) {
            return None;
        }
        let v = try_parse_date_uint64(octet).filter(|v| *v <= 255)?;
        Some(ip << 8 | v as u32)
    })
}

pub(crate) fn try_parse_ipv4_mask(s: &str) -> Option<u64> {
    let n = try_parse_uint64(s.strip_prefix('/')?).filter(|n| *n <= 32)?;
    Some(1 << (32 - n))
}

/// `hh:mm` or `hhmm` in nanoseconds.
pub(crate) fn try_parse_hhmm(s: &str) -> Option<i64> {
    let b = s.as_bytes();
    if !s.is_ascii() {
        return None;
    }
    let (hours, minutes) = match b.len() {
        5 if b[2] == b':' => (&s[..2], &s[3..]),
        4 => s.split_at(2),
        _ => return None,
    };
    let hours = try_parse_date_uint64(hours).filter(|v| *v <= 24)?;
    let minutes = try_parse_date_uint64(minutes).filter(|v| *v <= 60)?;
    Some(hours as i64 * NSECS_PER_HOUR + minutes as i64 * NSECS_PER_MINUTE)
}

/// Days since 1970-01-01; the month and the day may be out of range, as in `time.Date`.
pub(crate) fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = y + (m - 1).div_euclid(12);
    let m = (m - 1).rem_euclid(12) + 1;
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let doy = (153 * ((m + 9) % 12) + 2) / 5;
    era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468 + d - 1
}

/// The year, the month and the day of a number of days since 1970-01-01.
pub(crate) fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(m <= 2), m, doy - (153 * mp + 2) / 5 + 1)
}

/// `TryParseTimestampRFC3339Nano`.
fn try_parse_timestamp(s: &str) -> Option<i64> {
    if s.len() < "2006-01-02T15:04:05".len() || !s.is_ascii() {
        return None;
    }
    let b = s.as_bytes();
    if b[4] != b'-' || b[7] != b'-' || !matches!(b[10], b'T' | b' ') || b[13] != b':' || b[16] != b':' {
        return None;
    }
    let part = |from: usize, to: usize| try_parse_date_uint64(&s[from..to]).map(|v| v as i64);
    let year = part(0, 4).filter(|y| (1677..=2262).contains(y))?;
    let days = days_from_civil(year, part(5, 7)?, part(8, 10)?);
    let secs = days * 86_400 + part(11, 13)? * 3600 + part(14, 16)? * 60 + part(17, 19)?;
    if !(i64::MIN / 1_000_000_000..i64::MAX / 1_000_000_000).contains(&secs) {
        return None;
    }
    let (offset, frac) = split_timezone(&s[19..])?;
    let nsecs = sub_no_overflow(secs * 1_000_000_000, offset);
    if frac.is_empty() {
        return Some(nsecs);
    }
    let digits = frac.strip_prefix('.').unwrap_or(frac);
    if digits.len() > 9 {
        return None;
    }
    let n = try_parse_date_uint64(digits)?.wrapping_mul(10u64.pow(9 - digits.len() as u32));
    Some(nsecs.wrapping_add(n as i64))
}

/// The offset in nanoseconds, and the text in front of it.
fn split_timezone(s: &str) -> Option<(i64, &str)> {
    if let Some(s) = s.strip_suffix('Z') {
        return Some((0, s));
    }
    let Some(n) = s.rfind(['+', '-']) else { return Some((get_local_timezone_offset_nsecs(), s)) };
    let offset = try_parse_hhmm(&s[n + 1..])?;
    Some((if s[n..].starts_with('-') { -offset } else { offset }, &s[..n]))
}

/// `strconv.ParseFloat` for what [`is_likely_number`] accepts; hexadecimal floats aren't supported.
fn go_parse_float(s: &str) -> Option<f64> {
    let f = s.parse::<f64>().ok()?;
    let is_inf = s.strip_prefix(['-', '+']).unwrap_or(s).eq_ignore_ascii_case("inf");
    (f.is_finite() || is_inf).then_some(f)
}

fn is_likely_number(s: &str) -> bool {
    // Several dots are likely an IP address; colons and more than two dashes a timestamp.
    is_number_prefix(s) && s.matches('.').count() <= 1 && !s.contains(':') && s.matches('-').count() <= 2
}

/// `strconv.ParseInt(s, 0, 64)`.
fn go_parse_int(s: &str) -> Option<i64> {
    let (minus, s) = s.strip_prefix('-').map_or((false, s.strip_prefix('+').unwrap_or(s)), |s| (true, s));
    let n = go_parse_uint(s).ok()?;
    if minus { 0i64.checked_sub_unsigned(n) } else { i64::try_from(n).ok() }
}

/// `tryParseNumber`.
fn try_parse_number(s: &str) -> Option<f64> {
    if s.is_empty() {
        return None;
    }
    if let Some(f) = try_parse_float64(s) {
        return Some(f);
    }
    if let Some(n) = try_parse_duration(s) {
        return Some(n as f64);
    }
    if let Some(n) = try_parse_bytes(s) {
        return Some(n as f64);
    }
    if !is_likely_number(s) {
        return None;
    }
    go_parse_float(s).or_else(|| go_parse_int(s).map(|n| n as f64))
}

/// `parseMathNumber`; NaN if `s` isn't a number, a timestamp or an IPv4 address.
pub(crate) fn parse_math_number(s: &str) -> f64 {
    let timestamp = || try_parse_timestamp(s).map(|n| n as f64);
    try_parse_number(s).or_else(timestamp).or_else(|| try_parse_ipv4(s).map(f64::from)).unwrap_or(f64::NAN)
}

/// `strconv.ParseUint(s, 0, 64)`, with the reason of the failure.
fn go_parse_uint(s: &str) -> std::result::Result<u64, &'static str> {
    const SYNTAX: &str = "invalid syntax";
    let lower = s.to_ascii_lowercase();
    let (base, digits) = match lower.as_bytes() {
        [b'0', b'x', ..] => (16, &lower[2..]),
        [b'0', b'b', ..] => (2, &lower[2..]),
        [b'0', b'o', ..] => (8, &lower[2..]),
        [b'0', _, ..] => (8, &lower[1..]),
        _ => (10, lower.as_str()),
    };
    // An underscore may follow the base prefix and separate digits.
    let mut may_be_underscore = base != 10;
    let mut value = Some(0u64);
    let mut has_digits = false;
    for c in digits.chars() {
        if c == '_' {
            if !may_be_underscore {
                return Err(SYNTAX);
            }
            may_be_underscore = false;
            continue;
        }
        let d = c.to_digit(base).ok_or(SYNTAX)?;
        has_digits = true;
        may_be_underscore = true;
        value = value.and_then(|v| v.checked_mul(u64::from(base))?.checked_add(u64::from(d)));
    }
    if !has_digits || !may_be_underscore {
        return Err(SYNTAX);
    }
    value.ok_or("value out of range")
}

/// `parseUint`: an unsigned integer, a size in bytes or a duration.
pub(crate) fn parse_uint(s: &str) -> Result<u64> {
    if s.eq_ignore_ascii_case("inf") || s.eq_ignore_ascii_case("+inf") {
        return Ok(u64::MAX);
    }
    let reason = match go_parse_uint(s) {
        Ok(n) => return Ok(n),
        Err(reason) => reason,
    };
    let q = quote(s);
    let Some(n) = try_parse_bytes(s).or_else(|| try_parse_duration(s)) else {
        return Err(format!("cannot parse {q} as unsigned integer: strconv.ParseUint: parsing {q}: {reason}"));
    };
    u64::try_from(n).map_err(|_| format!("cannot parse negative value {q} as unsigned integer"))
}
