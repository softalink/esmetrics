//! The subset of Go `time.Parse` used by `ParseTimeAt`: `2006-01-02T15:04:05` prefixes and RFC 3339.
use anyhow::{Result, anyhow, bail};

/// Days since 1970-01-01 of the given date (Howard Hinnant's `days_from_civil`).
pub(super) fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn days_in_month(y: i64, m: i64) -> i64 {
    match m {
        2 if y % 4 == 0 && (y % 100 != 0 || y % 400 == 0) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

struct Cursor<'a>(&'a [u8]);

impl Cursor<'_> {
    /// Reads from `min` to `max` digits.
    fn number(&mut self, min: usize, max: usize) -> Option<i64> {
        let n = self.0.iter().take(max).take_while(|c| c.is_ascii_digit()).count();
        if n < min {
            return None;
        }
        let v = self.0[..n].iter().fold(0, |v, &c| v * 10 + i64::from(c - b'0'));
        self.0 = &self.0[n..];
        Some(v)
    }

    fn literal(&mut self, c: u8) -> Option<()> {
        self.0 = self.0.strip_prefix(&[c])?;
        Some(())
    }

    /// Reads an optional fraction of a second in nanoseconds.
    fn fraction(&mut self) -> i64 {
        let [b'.' | b',', d, ..] = self.0 else {
            return 0;
        };
        if !d.is_ascii_digit() {
            return 0;
        }
        self.0 = &self.0[1..];
        let mut nsec = 0;
        let mut scale = 100_000_000;
        while let Some((&c, rest)) = self.0.split_first().filter(|(c, _)| c.is_ascii_digit()) {
            nsec += i64::from(c - b'0') * scale;
            scale /= 10;
            self.0 = rest;
        }
        nsec
    }

    /// Reads `Z` or `+hh:mm` and returns the offset in seconds.
    fn zone(&mut self) -> Option<i64> {
        let (&sign, rest) = self.0.split_first()?;
        self.0 = rest;
        let sign = match sign {
            b'Z' => return Some(0),
            b'+' => 1,
            b'-' => -1,
            _ => return None,
        };
        let h = self.number(2, 2)?;
        self.literal(b':')?;
        let m = self.number(2, 2)?;
        (h <= 24 && m <= 60).then_some(sign * (h * 3600 + m * 60))
    }
}

/// The number of fields in the layout `2006-01-02T15:04:05`.
pub(super) const FIELDS: usize = 6;

/// Parses `value` according to the first `fields` fields of `2006-01-02T15:04:05`, followed by a
/// timezone if `with_zone` is set, and returns the Unix time in nanoseconds (UTC if no timezone).
///
/// Like Go's `UnixNano`, it wraps around for years which don't fit the result.
pub(super) fn parse(value: &str, fields: usize, with_zone: bool) -> Result<i64> {
    let err = || anyhow!("parsing time {value:?}: cannot parse it as a timestamp");
    let mut c = Cursor(value.as_bytes());
    // year, month, day, hour, minute, second
    let mut v = [0, 1, 1, 0, 0, 0];
    let mut nsec = 0;
    for (i, sep) in
        [None, Some(b'-'), Some(b'-'), Some(b'T'), Some(b':'), Some(b':')].into_iter().take(fields).enumerate()
    {
        if let Some(sep) = sep {
            c.literal(sep).ok_or_else(err)?;
        }
        // Go accepts one or two digits for the hour.
        let (min, max) = match i {
            0 => (4, 4),
            3 => (1, 2),
            _ => (2, 2),
        };
        v[i] = c.number(min, max).ok_or_else(err)?;
        if i == 5 {
            nsec = c.fraction();
        }
    }
    let offset = if with_zone { c.zone().ok_or_else(err)? } else { 0 };
    if !c.0.is_empty() {
        bail!("parsing time {value:?}: extra text");
    }
    let [y, month, day, hour, min, sec] = v;
    if !(1..=12).contains(&month) || day < 1 || day > days_in_month(y, month) || hour > 23 || min > 59 || sec > 59 {
        bail!("parsing time {value:?}: value out of range");
    }
    let secs = days_from_civil(y, month, day) * 86_400 + hour * 3600 + min * 60 + sec - offset;
    Ok((i128::from(secs) * 1_000_000_000 + i128::from(nsec)) as i64)
}
