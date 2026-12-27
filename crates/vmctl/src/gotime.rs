//! The part of Go's `time.Time` which the commands need: instants with a time zone, RFC 3339 and `String()`.
use std::cmp::Ordering;
use std::ffi::CStr;
use std::fmt;

use anyhow::{Result, anyhow};
use vm_runtime::clock;
use vm_runtime::gofmt::quote;
use vm_util::timeutil::{civil_from_days, days_from_civil};

const RFC3339: &str = "2006-01-02T15:04:05Z07:00";
const NANOS_PER_SEC: i128 = 1_000_000_000;
const SECS_PER_DAY: i64 = 86400;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Zone {
    Utc,
    /// The zone of the system.
    Local,
    /// Seconds east of UTC.
    Fixed(i32),
}

/// The offset and the abbreviation of the local zone at the given Unix time.
fn local_zone(unix_secs: i64) -> (i32, String) {
    // SAFETY: an all-zero `tm` is valid.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    // SAFETY: both pointers are valid for the call.
    if unsafe { libc::localtime_r(&raw const unix_secs, &raw mut tm) }.is_null() || tm.tm_zone.is_null() {
        return (0, "UTC".to_owned());
    }
    // SAFETY: a non-null `tm_zone` set by `localtime_r` is a NUL-terminated string.
    let name = unsafe { CStr::from_ptr(tm.tm_zone) }.to_string_lossy().into_owned();
    (tm.tm_gmtoff as i32, name)
}

/// An instant which is shown in a time zone. Comparisons ignore the zone, like `Time.Equal`.
#[derive(Clone, Copy, Debug)]
pub struct Time {
    unix_nanos: i128,
    pub zone: Zone,
}

impl PartialEq for Time {
    fn eq(&self, other: &Self) -> bool {
        self.unix_nanos == other.unix_nanos
    }
}

impl PartialOrd for Time {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        self.unix_nanos.partial_cmp(&other.unix_nanos)
    }
}

/// The fields of a date in some zone.
#[derive(Clone, Copy, Debug)]
pub struct Date {
    pub year: i64,
    /// May be out of the range 1..=12, as in Go's `time.Date`.
    pub month: i64,
    pub day: i64,
    /// Since the midnight.
    pub nanos: i128,
}

impl Time {
    pub fn now(zone: Zone) -> Time {
        Time { unix_nanos: i128::from(clock::now_nanos()), zone }
    }

    pub fn from_unix_millis(ms: i64, zone: Zone) -> Time {
        Time { unix_nanos: i128::from(ms) * 1_000_000, zone }
    }

    pub fn from_date(date: Date, zone: Zone) -> Time {
        let months = date.year * 12 + date.month - 1;
        let days = days_from_civil(months.div_euclid(12), months.rem_euclid(12) + 1, 1) + date.day - 1;
        let naive = i128::from(days * SECS_PER_DAY) * NANOS_PER_SEC + date.nanos;
        let offset = match zone {
            Zone::Utc => 0,
            Zone::Fixed(offset) => offset,
            Zone::Local => {
                let secs = naive.div_euclid(NANOS_PER_SEC) as i64;
                let (guess, _) = local_zone(secs);
                local_zone(secs - i64::from(guess)).0
            }
        };
        Time { unix_nanos: naive - i128::from(offset) * NANOS_PER_SEC, zone }
    }

    pub fn unix_secs(&self) -> i64 {
        self.unix_nanos.div_euclid(NANOS_PER_SEC) as i64
    }

    pub fn unix_millis(&self) -> i64 {
        self.unix_nanos.div_euclid(1_000_000) as i64
    }

    /// `UnixNano() / 1e6`, which rounds towards zero.
    pub fn unix_millis_truncated(&self) -> i64 {
        (self.unix_nanos / 1_000_000) as i64
    }

    pub fn add_nanos(self, nanos: i128) -> Time {
        Time { unix_nanos: self.unix_nanos + nanos, ..self }
    }

    fn offset_and_name(&self) -> (i32, String) {
        match self.zone {
            Zone::Utc => (0, "UTC".to_owned()),
            Zone::Local => local_zone(self.unix_secs()),
            Zone::Fixed(offset) => (offset, format_offset(offset, "")),
        }
    }

    pub fn date(&self) -> Date {
        let (offset, _) = self.offset_and_name();
        let naive = self.unix_nanos + i128::from(offset) * NANOS_PER_SEC;
        let nanos_per_day = i128::from(SECS_PER_DAY) * NANOS_PER_SEC;
        let (year, month, day) = civil_from_days(naive.div_euclid(nanos_per_day) as i64);
        Date { year, month, day, nanos: naive.rem_euclid(nanos_per_day) }
    }

    /// `2006-01-02<sep>15:04:05`
    fn date_time(&self, sep: char) -> String {
        let Date { year, month, day, nanos } = self.date();
        let secs = nanos / NANOS_PER_SEC;
        let (h, m, s) = (secs / 3600, secs / 60 % 60, secs % 60);
        format!("{year:04}-{month:02}-{day:02}{sep}{h:02}:{m:02}:{s:02}")
    }

    /// `Format(time.RFC3339)`
    pub fn rfc3339(&self) -> String {
        let (offset, _) = self.offset_and_name();
        let zone = if offset == 0 { "Z".to_owned() } else { format_offset(offset, ":") };
        self.date_time('T') + &zone
    }

    /// `time.Parse(time.RFC3339, value)`
    pub fn parse_rfc3339(value: &str) -> Result<Time> {
        Parser { value, rest: value.as_bytes() }.parse()
    }

    /// The timestamps of the standard `log` package.
    pub fn log_prefix() -> String {
        Time::now(Zone::Local).date_time(' ').replace('-', "/")
    }
}

/// `-0700` or `-07:00`
fn format_offset(offset: i32, sep: &str) -> String {
    let minutes = offset.abs() / 60;
    format!("{}{:02}{sep}{:02}", if offset < 0 { '-' } else { '+' }, minutes / 60, minutes % 60)
}

/// `Time.String`
impl fmt::Display for Time {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.date_time(' '))?;
        let nanos = self.unix_nanos.rem_euclid(NANOS_PER_SEC);
        if nanos != 0 {
            write!(f, ".{}", format!("{nanos:09}").trim_end_matches('0'))?;
        }
        let (offset, name) = self.offset_and_name();
        write!(f, " {} {name}", format_offset(offset, ""))
    }
}

struct Parser<'a> {
    value: &'a str,
    rest: &'a [u8],
}

impl Parser<'_> {
    fn quoted_rest(&self) -> String {
        quote(&String::from_utf8_lossy(self.rest))
    }

    fn bad(&self, layout_elem: &str) -> anyhow::Error {
        let (value, layout) = (quote(self.value), quote(RFC3339));
        anyhow!("parsing time {value} as {layout}: cannot parse {} as {}", self.quoted_rest(), quote(layout_elem))
    }

    fn out_of_range(&self, what: &str) -> anyhow::Error {
        anyhow!("parsing time {}: {what} out of range", quote(self.value))
    }

    fn expect(&mut self, c: char) -> Result<()> {
        self.rest = self.rest.strip_prefix(&[c as u8]).ok_or_else(|| self.bad(&c.to_string()))?;
        Ok(())
    }

    /// Reads a number of two digits, or of one digit unless `is_fixed`.
    fn number(&mut self, elem: &str, is_fixed: bool) -> Result<i64> {
        let digit = |i: usize| self.rest.get(i).filter(|c| c.is_ascii_digit()).map(|c| i64::from(c - b'0'));
        let (n, len) = match (digit(0), digit(1)) {
            (Some(a), Some(b)) => (a * 10 + b, 2),
            (Some(a), None) if !is_fixed => (a, 1),
            _ => return Err(self.bad(elem)),
        };
        self.rest = &self.rest[len..];
        Ok(n)
    }

    fn number_below(&mut self, elem: &str, is_fixed: bool, limit: i64, what: &str) -> Result<i64> {
        let n = self.number(elem, is_fixed)?;
        if n < limit { Ok(n) } else { Err(self.out_of_range(what)) }
    }

    fn fraction(&mut self) -> i64 {
        if !matches!(self.rest, [b'.' | b',', d, ..] if d.is_ascii_digit()) {
            return 0;
        }
        let digits = &self.rest[1..];
        let len = digits.iter().take_while(|c| c.is_ascii_digit()).count();
        let nanos = (0..9).fold(0, |acc, i| acc * 10 + digits[..len].get(i).map_or(0, |c| i64::from(c - b'0')));
        self.rest = &digits[len..];
        nanos
    }

    /// The offset from UTC in seconds, or `None` for `Z`.
    fn zone(&mut self) -> Result<Option<i32>> {
        const ELEM: &str = "Z07:00";
        if let Some(rest) = self.rest.strip_prefix(b"Z") {
            self.rest = rest;
            return Ok(None);
        }
        let digits = |a: u8, b: u8| {
            (a.is_ascii_digit() && b.is_ascii_digit()).then(|| i32::from(a - b'0') * 10 + i32::from(b - b'0'))
        };
        let &[sign, h1, h2, b':', m1, m2, ref rest @ ..] = self.rest else { return Err(self.bad(ELEM)) };
        let (Some(hours), Some(minutes)) = (digits(h1, h2), digits(m1, m2)) else { return Err(self.bad(ELEM)) };
        if hours > 24 {
            return Err(self.out_of_range("time zone offset hour"));
        }
        if minutes > 60 {
            return Err(self.out_of_range("time zone offset minute"));
        }
        let offset = (hours * 60 + minutes) * 60;
        let offset = match sign {
            b'+' => offset,
            b'-' => -offset,
            _ => return Err(self.bad(ELEM)),
        };
        self.rest = rest;
        Ok(Some(offset))
    }

    fn parse(mut self) -> Result<Time> {
        let year = match self.rest {
            [a, b, c, d, rest @ ..] if [a, b, c, d].iter().all(|c| c.is_ascii_digit()) => {
                self.rest = rest;
                [a, b, c, d].iter().fold(0, |acc, &&c| acc * 10 + i64::from(c - b'0'))
            }
            _ => return Err(self.bad("2006")),
        };
        self.expect('-')?;
        let month = self.number_below("01", true, 13, "month")?;
        if month == 0 {
            return Err(self.out_of_range("month"));
        }
        self.expect('-')?;
        let day = self.number("02", true)?;
        self.expect('T')?;
        let hour = self.number_below("15", false, 24, "hour")?;
        self.expect(':')?;
        let minute = self.number_below("04", true, 60, "minute")?;
        self.expect(':')?;
        let second = self.number_below("05", true, 60, "second")?;
        let nanos = self.fraction();
        let offset = self.zone()?;
        if !self.rest.is_empty() {
            return Err(anyhow!("parsing time {}: extra text: {}", quote(self.value), self.quoted_rest()));
        }
        let first = days_from_civil(year, month, 1);
        let next = if month == 12 { days_from_civil(year + 1, 1, 1) } else { days_from_civil(year, month + 1, 1) };
        if day < 1 || day > next - first {
            return Err(self.out_of_range("day"));
        }
        let secs = i128::from(hour * 3600 + minute * 60 + second);
        let date = Date { year, month, day, nanos: secs * NANOS_PER_SEC + i128::from(nanos) };
        let Some(offset) = offset else { return Ok(Time::from_date(date, Zone::Utc)) };
        let t = Time::from_date(date, Zone::Fixed(offset));
        // Go prefers the local zone if it has the same offset.
        let zone = if local_zone(t.unix_secs()).0 == offset { Zone::Local } else { t.zone };
        Ok(Time { zone, ..t })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_formats() {
        let t = Time::parse_rfc3339("2022-01-31T23:59:59.999999999Z").unwrap();
        assert_eq!((t.unix_millis(), t.rfc3339().as_str()), (1_643_673_599_999, "2022-01-31T23:59:59Z"));
        assert_eq!(t.to_string(), "2022-01-31 23:59:59.999999999 +0000 UTC");
        let t = Time::parse_rfc3339("2024-02-29T1:02:03.5+13:45").unwrap();
        assert_eq!(t.rfc3339(), "2024-02-29T01:02:03+13:45");
        assert_eq!(t.to_string(), "2024-02-29 01:02:03.5 +1345 +1345");
        assert_eq!(t.unix_secs(), 1_709_119_023);
        let t = Time::parse_rfc3339("2020-01-01T00:00:00,123-01:30").unwrap();
        assert_eq!(
            (t.to_string().as_str(), t.unix_millis()),
            ("2020-01-01 00:00:00.123 -0130 -0130", 1_577_842_200_123)
        );
        assert_eq!(Time::from_unix_millis(-1, Zone::Utc).to_string(), "1969-12-31 23:59:59.999 +0000 UTC");
    }

    /// The errors were printed by Go.
    #[test]
    fn reports_errors_like_go() {
        for (value, want) in [
            ("2020", r#"parsing time "2020" as "2006-01-02T15:04:05Z07:00": cannot parse "" as "-""#),
            ("", r#"parsing time "" as "2006-01-02T15:04:05Z07:00": cannot parse "" as "2006""#),
            ("2020-13-01T00:00:00Z", r#"parsing time "2020-13-01T00:00:00Z": month out of range"#),
            ("2021-02-29T00:00:00Z", r#"parsing time "2021-02-29T00:00:00Z": day out of range"#),
            ("2020-01-01T24:00:00Z", r#"parsing time "2020-01-01T24:00:00Z": hour out of range"#),
            (
                "2020-01-01T00:00:00",
                r#"parsing time "2020-01-01T00:00:00" as "2006-01-02T15:04:05Z07:00": cannot parse "" as "Z07:00""#,
            ),
            ("2020-01-01T00:00:00Zz", r#"parsing time "2020-01-01T00:00:00Zz": extra text: "z""#),
            (
                "2020-01-01T00:00:00+25:00",
                r#"parsing time "2020-01-01T00:00:00+25:00": time zone offset hour out of range"#,
            ),
            (
                "2020-1-01T00:00:00Z",
                r#"parsing time "2020-1-01T00:00:00Z" as "2006-01-02T15:04:05Z07:00": cannot parse "1-01T00:00:00Z" as "01""#,
            ),
            (
                "2020-01-01T00:00:00.Z",
                r#"parsing time "2020-01-01T00:00:00.Z" as "2006-01-02T15:04:05Z07:00": cannot parse ".Z" as "Z07:00""#,
            ),
        ] {
            assert_eq!(Time::parse_rfc3339(value).unwrap_err().to_string(), want);
        }
    }
}
