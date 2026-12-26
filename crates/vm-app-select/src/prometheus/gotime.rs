//! `Time.Format` and the needed part of `time.Parse` of Go.
use std::ffi::CStr;
use std::io::Write;

use anyhow::{Result, bail};
use vm_runtime::gofmt::Quoted;

const SECS_PER_DAY: i64 = 24 * 3600;
const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];
const WEEKDAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];

/// The time zone of the formatted time.
#[derive(Clone, Copy)]
pub(super) enum Zone {
    /// `time.Local`
    Local,
    #[cfg(test)]
    Utc,
}

impl Zone {
    /// Returns the abbreviation of the zone and its offset from UTC in seconds at the given unix time.
    fn at(self, unix: i64) -> (String, i64) {
        match self {
            Zone::Local => local_zone(unix),
            #[cfg(test)]
            Zone::Utc => ("UTC".to_owned(), 0),
        }
    }
}

fn local_zone(unix: i64) -> (String, i64) {
    let time = unix as libc::time_t;
    // SAFETY: an all-zero `tm` is a valid value of this plain C struct.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    // SAFETY: both pointers are valid for the duration of the call.
    if unsafe { libc::localtime_r(&time, &mut tm) }.is_null() || tm.tm_zone.is_null() {
        return ("UTC".to_owned(), 0);
    }
    // SAFETY: a non-null `tm_zone` set by `localtime_r` is a NUL-terminated string.
    let name = unsafe { CStr::from_ptr(tm.tm_zone) }.to_string_lossy().into_owned();
    (name, tm.tm_gmtoff as i64)
}

/// Year, month and day of the given day since the Unix epoch.
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(month <= 2), month, doy - (153 * mp + 2) / 5 + 1)
}

/// The inverse of [`civil_from_days`].
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let yoe = y.rem_euclid(400);
    let doy = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    y.div_euclid(400) * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468
}

/// An element of a layout.
#[derive(Clone, Copy)]
enum Chunk {
    /// The first letters of the month, or all of them.
    Month(usize),
    Weekday(usize),
    /// Padded with the char to the width.
    Number(Field, usize, u8),
    LongYear,
    Pm(&'static str, &'static str),
    ZoneName,
    Offset {
        z_for_utc: bool,
        colon: bool,
        minutes: bool,
        seconds: bool,
    },
    /// The separator, the number of digits and whether trailing zeros are kept.
    Fraction(u8, usize, bool),
}

#[derive(Clone, Copy)]
enum Field {
    Month,
    Day,
    YearDay,
    Hour,
    Hour12,
    Minute,
    Second,
    Year,
}

/// The layout elements found by their text alone. Longer ones precede their prefixes.
const CHUNKS: &[(&str, Chunk)] = &[
    ("January", Chunk::Month(usize::MAX)),
    ("Monday", Chunk::Weekday(usize::MAX)),
    ("MST", Chunk::ZoneName),
    ("01", Chunk::Number(Field::Month, 2, b'0')),
    ("02", Chunk::Number(Field::Day, 2, b'0')),
    ("03", Chunk::Number(Field::Hour12, 2, b'0')),
    ("04", Chunk::Number(Field::Minute, 2, b'0')),
    ("05", Chunk::Number(Field::Second, 2, b'0')),
    ("06", Chunk::Number(Field::Year, 2, b'0')),
    ("002", Chunk::Number(Field::YearDay, 3, b'0')),
    ("15", Chunk::Number(Field::Hour, 2, b'0')),
    ("1", Chunk::Number(Field::Month, 0, b'0')),
    ("2006", Chunk::LongYear),
    ("2", Chunk::Number(Field::Day, 0, b'0')),
    ("_2", Chunk::Number(Field::Day, 2, b' ')),
    ("__2", Chunk::Number(Field::YearDay, 3, b' ')),
    ("3", Chunk::Number(Field::Hour12, 0, b'0')),
    ("4", Chunk::Number(Field::Minute, 0, b'0')),
    ("5", Chunk::Number(Field::Second, 0, b'0')),
    ("PM", Chunk::Pm("AM", "PM")),
    ("pm", Chunk::Pm("am", "pm")),
    ("-070000", offset(false, false, true, true)),
    ("-07:00:00", offset(false, true, true, true)),
    ("-0700", offset(false, false, true, false)),
    ("-07:00", offset(false, true, true, false)),
    ("-07", offset(false, false, false, false)),
    ("Z070000", offset(true, false, true, true)),
    ("Z07:00:00", offset(true, true, true, true)),
    ("Z0700", offset(true, false, true, false)),
    ("Z07:00", offset(true, true, true, false)),
    ("Z07", offset(true, false, false, false)),
];

const fn offset(z_for_utc: bool, colon: bool, minutes: bool, seconds: bool) -> Chunk {
    Chunk::Offset { z_for_utc, colon, minutes, seconds }
}

/// Returns the layout element at the start of `s` and its length.
fn chunk_at(s: &[u8]) -> Option<(Chunk, usize)> {
    if s.starts_with(b"_2006") {
        // This is a literal `_` followed by the year.
        return None;
    }
    if let Some((text, chunk)) = CHUNKS.iter().find(|(text, _)| s.starts_with(text.as_bytes())) {
        return Some((*chunk, text.len()));
    }
    let is_word = !s.get(3).is_some_and(u8::is_ascii_lowercase);
    if s.starts_with(b"Jan") && is_word {
        return Some((Chunk::Month(3), 3));
    }
    if s.starts_with(b"Mon") && is_word {
        return Some((Chunk::Weekday(3), 3));
    }
    if let [separator @ (b'.' | b','), digit @ (b'0' | b'9'), ..] = *s {
        let digits = s[1..].iter().take_while(|&&c| c == digit).count();
        if !s.get(1 + digits).is_some_and(u8::is_ascii_digit) {
            return Some((Chunk::Fraction(separator, digits, digit == b'0'), 1 + digits));
        }
    }
    None
}

/// `time.UnixMilli(ms).In(zone).AppendFormat(dst, layout)`
pub(super) fn append_format(dst: &mut Vec<u8>, ms: i64, layout: &str, zone: Zone) {
    let unix = ms.div_euclid(1000);
    let nanos = ms.rem_euclid(1000) * 1_000_000;
    let (zone_name, offset) = zone.at(unix);
    let local = unix + offset;
    let (days, secs) = (local.div_euclid(SECS_PER_DAY), local.rem_euclid(SECS_PER_DAY));
    let (year, month, day) = civil_from_days(days);
    let hour = secs / 3600;
    let field = |f: Field| match f {
        Field::Month => month,
        Field::Day => day,
        Field::YearDay => days - days_from_civil(year, 1, 1) + 1,
        Field::Hour => hour,
        Field::Hour12 => (hour + 11) % 12 + 1,
        Field::Minute => secs / 60 % 60,
        Field::Second => secs % 60,
        Field::Year => year.abs() % 100,
    };

    let mut rest = layout.as_bytes();
    while let Some(&c) = rest.first() {
        let Some((chunk, len)) = chunk_at(rest) else {
            dst.push(c);
            rest = &rest[1..];
            if c == b'_' && rest.starts_with(b"2006") {
                append_year(dst, year);
                rest = &rest[4..];
            }
            continue;
        };
        rest = &rest[len..];
        match chunk {
            Chunk::Month(n) => append_prefix(dst, MONTHS[month as usize - 1], n),
            // 1970-01-01 was a Thursday.
            Chunk::Weekday(n) => append_prefix(dst, WEEKDAYS[(days + 4).rem_euclid(7) as usize], n),
            Chunk::Number(f, width, pad) => append_padded(dst, field(f), width, pad),
            Chunk::LongYear => append_year(dst, year),
            Chunk::Pm(am, pm) => dst.extend_from_slice(if hour >= 12 { pm } else { am }.as_bytes()),
            Chunk::ZoneName if !zone_name.is_empty() => dst.extend_from_slice(zone_name.as_bytes()),
            Chunk::ZoneName => append_offset(dst, offset, false, true, false),
            Chunk::Offset { z_for_utc: true, .. } if offset == 0 => dst.push(b'Z'),
            Chunk::Offset { colon, minutes, seconds, .. } => append_offset(dst, offset, colon, minutes, seconds),
            Chunk::Fraction(separator, digits, keep_zeros) => {
                append_fraction(dst, nanos, separator, digits, keep_zeros);
            }
        }
    }
}

fn append_prefix(dst: &mut Vec<u8>, name: &str, n: usize) {
    dst.extend_from_slice(&name.as_bytes()[..n.min(name.len())]);
}

/// Appends the non-negative `n`.
fn append_padded(dst: &mut Vec<u8>, n: i64, width: usize, pad: u8) {
    let digits = n.to_string();
    dst.resize(dst.len() + width.saturating_sub(digits.len()), pad);
    dst.extend_from_slice(digits.as_bytes());
}

fn append_year(dst: &mut Vec<u8>, year: i64) {
    if year < 0 {
        dst.push(b'-');
    }
    append_padded(dst, year.abs(), 4, b'0');
}

fn append_offset(dst: &mut Vec<u8>, offset: i64, colon: bool, minutes: bool, seconds: bool) {
    // As in Go, the sign is taken from the offset in minutes.
    dst.push(if offset / 60 < 0 { b'-' } else { b'+' });
    let abs = offset.abs();
    append_padded(dst, abs / 3600, 2, b'0');
    for (is_needed, n) in [(minutes, abs / 60 % 60), (seconds, abs % 60)] {
        if is_needed {
            if colon {
                dst.push(b':');
            }
            append_padded(dst, n, 2, b'0');
        }
    }
}

/// `appendNano`
fn append_fraction(dst: &mut Vec<u8>, nanos: i64, separator: u8, digits: usize, keep_zeros: bool) {
    if !keep_zeros && (digits == 0 || nanos == 0) {
        return;
    }
    let start = dst.len();
    dst.push(separator);
    // Writing to a Vec cannot fail.
    let _ = write!(dst, "{nanos:09}");
    if digits < 9 {
        dst.truncate(start + 1 + digits);
    }
    if !keep_zeros {
        while dst.last() == Some(&b'0') {
            dst.pop();
        }
        if dst.len() == start + 1 {
            dst.pop();
        }
    }
}

/// `time.Parse("2006-01-02", s)`: returns the days since the Unix epoch.
pub(super) fn parse_date(s: &str) -> Result<i64> {
    let quoted = Quoted(s);
    let mut rest = s;
    let mut fields = [0; 3];
    for (i, layout) in ["2006", "-", "01", "-", "02"].into_iter().enumerate() {
        let is_valid = |v: &str| if layout == "-" { v == "-" } else { v.bytes().all(|c| c.is_ascii_digit()) };
        let Some((value, tail)) = rest.split_at_checked(layout.len()).filter(|(v, _)| is_valid(v)) else {
            bail!("parsing time {quoted} as \"2006-01-02\": cannot parse {} as {}", Quoted(rest), Quoted(layout));
        };
        rest = tail;
        if layout != "-" {
            fields[i / 2] = value.parse()?;
        }
        if layout == "01" && !(1..=12).contains(&fields[1]) {
            bail!("parsing time {quoted}: month out of range");
        }
    }
    if !rest.is_empty() {
        bail!("parsing time {quoted}: extra text: {}", Quoted(rest));
    }
    let [year, month, day] = fields;
    let days = days_from_civil(year, month, day);
    if day < 1 || civil_from_days(days) != (year, month, day) {
        bail!("parsing time {quoted}: day out of range");
    }
    Ok(days)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The expected values are produced by Go.
    #[test]
    fn formats_like_go() {
        let f = |ms: i64, layout: &str, expected: &str| {
            let mut dst = Vec::new();
            append_format(&mut dst, ms, layout, Zone::Utc);
            assert_eq!(String::from_utf8(dst).unwrap(), expected, "layout={layout:?}");
        };
        // 2024-02-05T03:04:09.120Z, Monday
        let ms = 1_707_102_249_120;
        f(ms, "2006-01-02T15:04:05.999Z07:00", "2024-02-05T03:04:09.12Z");
        f(ms - 120, "2006-01-02T15:04:05.999Z07:00", "2024-02-05T03:04:09Z");
        f(ms, "Mon Jan _2 15:04:05 2006", "Mon Feb  5 03:04:09 2024");
        f(ms, "Monday, 02-Jan-06 15:04:05 MST", "Monday, 05-Feb-24 03:04:09 UTC");
        f(ms, "January 2 3:4:5PM pm 03", "February 5 3:4:9AM am 03");
        f(ms, "002 __2 1 _2006", "036  36 2 _2024");
        f(ms, "-0700 -07:00 -07 -070000 -07:00:00 Z0700 Z07", "+0000 +00:00 +00 +000000 +00:00:00 Z Z");
        f(ms, "05.000 05,0000 05.00x .01 .999", "09.120 09,1200 09.12x .02 .12");
        f(ms, "Month Januaryx Janx Mond", "Month Februaryx Janx Mond");
        f(ms, "", "");
        f(ms + 12 * 3_600_000, "3PM 15 03", "3PM 15 03");
        f(-1, "2006-01-02 15:04:05.000", "1969-12-31 23:59:59.999");
        f(1_704_067_200_000, "3 PM", "12 AM");
    }

    #[test]
    fn formats_offsets() {
        let f = |offset, colon, minutes, seconds, expected: &str| {
            let mut dst = Vec::new();
            append_offset(&mut dst, offset, colon, minutes, seconds);
            assert_eq!(String::from_utf8(dst).unwrap(), expected);
        };
        f(19_800, true, true, false, "+05:30");
        f(-12_600, false, true, false, "-0330");
        f(3_661, true, true, true, "+01:01:01");
        f(-3_600, false, false, false, "-01");
    }

    #[test]
    fn parses_dates_like_go() {
        assert_eq!(parse_date("1970-01-02").unwrap(), 1);
        assert_eq!(parse_date("2024-02-29").unwrap(), 19_782);
        let f = |s: &str, expected: &str| assert_eq!(parse_date(s).unwrap_err().to_string(), expected);
        f("foo", r#"parsing time "foo" as "2006-01-02": cannot parse "foo" as "2006""#);
        f("2024/01/02", r#"parsing time "2024/01/02" as "2006-01-02": cannot parse "/01/02" as "-""#);
        f("2024-1-02", r#"parsing time "2024-1-02" as "2006-01-02": cannot parse "1-02" as "01""#);
        f("2024-13-02", r#"parsing time "2024-13-02": month out of range"#);
        f("2023-02-29", r#"parsing time "2023-02-29": day out of range"#);
        f("2023-02-00", r#"parsing time "2023-02-00": day out of range"#);
        f("2023-02-01T", r#"parsing time "2023-02-01T": extra text: "T""#);
    }
}
