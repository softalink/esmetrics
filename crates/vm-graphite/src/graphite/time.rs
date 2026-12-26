//! The time parsing of `render_api.go` and the calendar math of Go's `time` package.

use anyhow::{Result, anyhow, bail};
use vm_runtime::gofmt;

use super::series::go_int;

pub(crate) const MSECS_PER_DAY: i64 = 24 * 3600 * 1000;
const SECS_PER_DAY: i64 = 24 * 3600;

/// The time zone of the request time (`startTime.Location()`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Location {
    #[cfg_attr(not(test), allow(dead_code))]
    Utc,
    Local,
}

impl Location {
    /// The offset from UTC at the given unix time.
    fn offset_secs(self, unix: i64) -> i64 {
        match self {
            Location::Utc => 0,
            Location::Local => {
                let t = unix as libc::time_t;
                // SAFETY: an all-zero `tm` is a valid value of this plain C struct.
                let mut tm: libc::tm = unsafe { std::mem::zeroed() };
                // SAFETY: both pointers are valid for the call, which doesn't keep them.
                let ok = unsafe { !libc::localtime_r(&t, &mut tm).is_null() };
                if ok { tm.tm_gmtoff as i64 } else { 0 }
            }
        }
    }

    /// The wall clock time of the unix time in milliseconds.
    pub fn civil(self, ms: i64) -> Civil {
        let secs = ms.div_euclid(1000);
        let local = secs + self.offset_secs(secs);
        let days = local.div_euclid(SECS_PER_DAY);
        let rem = local.rem_euclid(SECS_PER_DAY);
        let (year, month, day) = civil_from_days(days);
        Civil {
            year,
            month,
            day,
            hour: rem / 3600,
            minute: rem / 60 % 60,
            second: rem % 60,
            millis: ms.rem_euclid(1000),
            // 1970-01-01 was a Thursday.
            weekday: (days + 4).rem_euclid(7),
        }
    }

    /// `time.Date(..).UnixNano() / 1e6`: out of range fields are normalized.
    pub fn date(self, c: &Civil) -> i64 {
        let months = c.year * 12 + c.month - 1;
        let days = days_from_civil(months.div_euclid(12), months.rem_euclid(12) + 1, 1) + c.day - 1;
        let local = days * SECS_PER_DAY + c.hour * 3600 + c.minute * 60 + c.second;
        let offset = self.offset_secs(local - self.offset_secs(local));
        (local - offset) * 1000 + c.millis
    }
}

/// A date and time of day. `weekday` is 0 for Sunday.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Civil {
    pub year: i64,
    pub month: i64,
    pub day: i64,
    pub hour: i64,
    pub minute: i64,
    pub second: i64,
    pub millis: i64,
    pub weekday: i64,
}

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

/// Takes `min..=max` digits from `s`.
fn digits(s: &mut &[u8], min: usize, max: usize) -> Option<i64> {
    let n = s.iter().take(max).take_while(|c| c.is_ascii_digit()).count();
    if n < min {
        return None;
    }
    let v = s[..n].iter().fold(0, |v, &c| v * 10 + i64::from(c - b'0'));
    *s = &s[n..];
    Some(v)
}

/// The subset of `time.Parse` for the layouts of [`parse_time`]. The layout chars are `Y`
/// (2006), `y` (06), `M` (01), `D` (02), `h` (15), `m` (04), `s` (05) and `Z` (Z07:00);
/// everything else is literal. Returns unix milliseconds; times without a zone are UTC.
fn parse_layout(layout: &str, value: &str) -> Option<i64> {
    let mut s = value.as_bytes();
    let mut c = Civil { month: 1, day: 1, ..Civil::default() };
    let mut offset = 0;
    for &l in layout.as_bytes() {
        match l {
            b'Y' => c.year = digits(&mut s, 4, 4)?,
            b'y' => {
                let y = digits(&mut s, 2, 2)?;
                c.year = y + if y >= 69 { 1900 } else { 2000 };
            }
            b'M' => c.month = digits(&mut s, 2, 2)?,
            b'D' => c.day = digits(&mut s, 2, 2)?,
            b'h' => c.hour = digits(&mut s, 1, 2)?,
            b'm' => c.minute = digits(&mut s, 2, 2)?,
            b's' => {
                c.second = digits(&mut s, 2, 2)?;
                // Fractional seconds are accepted even if the layout has none.
                if let [b'.' | b',', d, ..] = s
                    && d.is_ascii_digit()
                {
                    s = &s[1..];
                    let n = s.iter().take_while(|c| c.is_ascii_digit()).count();
                    let ms = s[..n].iter().chain(b"000").take(3).fold(0, |v, &c| v * 10 + i64::from(c - b'0'));
                    c.millis = ms;
                    s = &s[n..];
                }
            }
            b'Z' => match s {
                [b'Z', tail @ ..] => s = tail,
                [sign @ (b'+' | b'-'), tail @ ..] => {
                    s = tail;
                    let hours = digits(&mut s, 2, 2)?;
                    s = s.strip_prefix(b":")?;
                    let minutes = digits(&mut s, 2, 2)?;
                    if hours > 24 || minutes > 60 {
                        return None;
                    }
                    offset = (hours * 3600 + minutes * 60) * 1000;
                    if *sign == b'-' {
                        offset = -offset;
                    }
                }
                _ => return None,
            },
            // A space of the layout matches any number of spaces.
            b' ' => {
                if !s.is_empty() && s[0] != b' ' {
                    return None;
                }
                while let Some(tail) = s.strip_prefix(b" ") {
                    s = tail;
                }
            }
            _ => s = s.strip_prefix(&[l])?,
        }
    }
    if !s.is_empty() || !(1..=12).contains(&c.month) || c.hour > 23 || c.minute > 59 || c.second > 59 {
        return None;
    }
    let days_in_month =
        days_from_civil(c.year + c.month / 12, c.month % 12 + 1, 1) - days_from_civil(c.year, c.month, 1);
    if !(1..=days_in_month).contains(&c.day) {
        return None;
    }
    Some(Location::Utc.date(&c) - offset)
}

/// Parses Graphite time. Relative times are relative to `start_time` in milliseconds.
pub(crate) fn parse_time(start_time: i64, s: &str) -> Result<i64> {
    let today = start_time - start_time % MSECS_PER_DAY;
    match s {
        "now" => return Ok(start_time),
        "today" => return Ok(today),
        "yesterday" => return Ok(today - MSECS_PER_DAY),
        _ => {}
    }
    const LAYOUTS: [&str; 7] = [
        // RFC3339
        "Y-M-DTh:m:sZ",
        "h:m_YMD",
        "h:mYMD",
        "YMD",
        "h:m YMD",
        "Y-M-D",
        "M/D/y",
    ];
    if let Some(ms) = LAYOUTS.iter().find_map(|layout| parse_layout(layout, s)) {
        return Ok(ms);
    }
    // Unix timestamp
    if let Ok(n) = s.parse::<i64>() {
        return Ok(n.wrapping_mul(1000));
    }
    if let Ok(interval) = parse_interval(s) {
        return Ok(start_time.wrapping_add(interval));
    }
    Err(anyhow!("unsupported time {}", gofmt::quote(s)))
}

/// Returns the Graphite interval `s` in milliseconds.
pub(crate) fn parse_interval(s: &str) -> Result<i64> {
    let s = s.trim();
    let end = s.find(|c: char| !matches!(c, '-' | '+' | '.' | '0'..='9')).unwrap_or(s.len());
    let (prefix, suffix) = s.split_at(end);
    let n: f64 = prefix.parse().map_err(|_| {
        anyhow!(
            "cannot parse interval {}: strconv.ParseFloat: parsing {}: invalid syntax",
            gofmt::quote(s),
            gofmt::quote(prefix)
        )
    })?;
    let suffix = suffix.trim();
    if suffix.is_empty() {
        bail!("missing suffix for interval {}; expecting s, min, h, d, w, mon or y suffix", gofmt::quote(s));
    }
    let has = |p: &str| suffix.starts_with(p);
    let m: i64 = if has("ms") {
        1
    } else if has("s") {
        1000
    } else if has("mi") || has("m") && !has("mo") {
        60 * 1000
    } else if has("h") {
        3600 * 1000
    } else if has("d") {
        MSECS_PER_DAY
    } else if has("w") {
        7 * MSECS_PER_DAY
    } else if has("mo") {
        30 * MSECS_PER_DAY
    } else if has("y") {
        365 * MSECS_PER_DAY
    } else {
        bail!("unsupported interval {}", gofmt::quote(s));
    };
    Ok(go_int(n * m as f64))
}
