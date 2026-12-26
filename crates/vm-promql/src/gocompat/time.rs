//! UTC calendar fields and time zone offsets as Go's `time` package computes them.
use anyhow::{Context, Result, anyhow, bail};

/// The fields of `time.Unix(secs, 0).UTC()`.
pub(crate) struct Civil {
    pub year: i64,
    /// 1..=12
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
    /// Days since Sunday.
    pub weekday: u32,
    /// 1-based.
    pub year_day: u32,
}

/// Days since 1970-01-01 of the given date.
fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y.wrapping_sub(1) } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = i64::from(if m > 2 { m - 3 } else { m + 9 });
    let doy = (153 * mp + 2) / 5 + i64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era.wrapping_mul(146_097).wrapping_add(doe - 719_468)
}

pub(crate) fn civil(secs: i64) -> Civil {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400) as u32;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = yoe + era * 400 + i64::from(month <= 2);
    Civil {
        year,
        month,
        day,
        hour: rem / 3600,
        minute: rem / 60 % 60,
        second: rem % 60,
        weekday: (days + 4).rem_euclid(7) as u32,
        year_day: (days - days_from_civil(year, 1, 1) + 1) as u32,
    }
}

/// `t.UTC().Format("2006-01-02T15:04:05.999Z")`
pub(crate) fn format_rfc3339_millis(ms: i64) -> String {
    let c = civil(ms.div_euclid(1000));
    let mut s = format!("{:04}-{:02}-{:02}T{:02}:{:02}:{:02}", c.year, c.month, c.day, c.hour, c.minute, c.second);
    let frac = ms.rem_euclid(1000);
    if frac != 0 {
        let digits = format!("{frac:03}");
        s.push('.');
        s.push_str(digits.trim_end_matches('0'));
    }
    s.push('Z');
    s
}

/// A time zone loaded from a TZif file.
pub(crate) struct Location {
    transitions: Vec<i64>,
    /// The offset in effect after the transition with the same index.
    offsets: Vec<i64>,
    first_offset: i64,
    /// The POSIX TZ string applying after the last transition.
    extend: Option<PosixTz>,
}

impl Location {
    fn utc() -> Self {
        Self { transitions: Vec::new(), offsets: Vec::new(), first_offset: 0, extend: None }
    }

    /// `time.LoadLocation(name)`
    pub(crate) fn load(name: &str) -> Result<Self> {
        if name.is_empty() || name == "UTC" {
            return Ok(Self::utc());
        }
        if name.contains("..") || name.starts_with('/') || name.starts_with('\\') {
            bail!("time: invalid location name");
        }
        let path = if name == "Local" {
            match std::env::var("TZ") {
                Ok(tz) if tz.is_empty() || tz == "UTC" => return Ok(Self::utc()),
                Ok(tz) => return Self::load(tz.trim_start_matches(':')),
                Err(_) => "/etc/localtime".to_owned(),
            }
        } else {
            let dir = std::env::var("ZONEINFO").unwrap_or_else(|_| "/usr/share/zoneinfo".to_owned());
            format!("{dir}/{name}")
        };
        let data = std::fs::read(path).map_err(|_| anyhow!("unknown time zone {name}"))?;
        Self::parse(&data).context("malformed time zone information")
    }

    fn parse(data: &[u8]) -> Option<Self> {
        // The counts of a TZif header: isutcnt, isstdcnt, leapcnt, timecnt, typecnt, charcnt.
        let header = |d: &[u8]| -> Option<[usize; 6]> {
            if d.get(..4)? != b"TZif" {
                return None;
            }
            let mut n = [0; 6];
            for (i, v) in n.iter_mut().enumerate() {
                *v = u32::from_be_bytes(d.get(20 + 4 * i..24 + 4 * i)?.try_into().ok()?) as usize;
            }
            Some(n)
        };
        let version = *data.get(4)?;
        let mut d = data;
        let mut width = 4;
        if version >= b'2' {
            let [isut, isstd, leap, time, typ, chars] = header(d)?;
            d = d.get(44 + time * 5 + typ * 6 + chars + leap * 8 + isstd + isut..)?;
            width = 8;
        }
        let [isut, isstd, leap, time, typ, chars] = header(d)?;
        let body = d.get(44..)?;
        let times = body.get(..time * width)?;
        let indexes = body.get(time * width..time * (width + 1))?;
        let types = body.get(time * (width + 1)..time * (width + 1) + typ * 6)?;
        let offset_of = |i: usize| -> Option<i64> {
            let b = types.get(i * 6..i * 6 + 4)?;
            Some(i64::from(i32::from_be_bytes(b.try_into().ok()?)))
        };
        let mut transitions = Vec::with_capacity(time);
        let mut offsets = Vec::with_capacity(time);
        for i in 0..time {
            let b = &times[i * width..(i + 1) * width];
            transitions.push(if width == 8 {
                i64::from_be_bytes(b.try_into().ok()?)
            } else {
                i64::from(i32::from_be_bytes(b.try_into().ok()?))
            });
            offsets.push(offset_of(usize::from(indexes[i]))?);
        }
        // Times before the first transition use the first standard time type.
        let first = (0..typ).find(|&i| types.get(i * 6 + 4) == Some(&0)).unwrap_or(0);
        let footer = body.get(time * (width + 1) + typ * 6 + chars + leap * (width + 4) + isstd + isut..)?;
        let extend = if width == 8 {
            std::str::from_utf8(footer).ok().and_then(|s| PosixTz::parse(s.trim_matches('\n')))
        } else {
            None
        };
        Some(Self { transitions, offsets, first_offset: offset_of(first)?, extend })
    }

    /// Returns the offset in seconds east of UTC at the given time.
    pub(crate) fn offset(&self, secs: i64) -> i64 {
        let n = self.transitions.partition_point(|&t| t <= secs);
        if n == self.transitions.len()
            && let Some(tz) = &self.extend
        {
            return tz.offset(secs);
        }
        if n == 0 { self.first_offset } else { self.offsets[n - 1] }
    }
}

/// The date of a DST change in a POSIX TZ string.
#[derive(Clone, Copy)]
enum Rule {
    Julian(i64),
    DayOfYear(i64),
    MonthWeekDay(u32, u32, u32),
}

/// The DST offset and the start and end rules with their times of day.
type Dst = (i64, (Rule, i64), (Rule, i64));

struct PosixTz {
    std_offset: i64,
    dst: Option<Dst>,
}

fn skip_name(s: &str) -> Option<&str> {
    if let Some(rest) = s.strip_prefix('<') {
        return rest.split_once('>').map(|(_, r)| r);
    }
    let n = s.find(|c: char| !c.is_ascii_alphabetic()).unwrap_or(s.len());
    if n < 3 { None } else { Some(&s[n..]) }
}

/// Parses `[+-]hh[:mm[:ss]]` into seconds.
fn parse_hms(s: &str) -> Option<(i64, &str)> {
    let (sign, mut s) = match s.as_bytes().first()? {
        b'-' => (-1, &s[1..]),
        b'+' => (1, &s[1..]),
        _ => (1, s),
    };
    let mut total = 0;
    for (i, unit) in [3600, 60, 1].into_iter().enumerate() {
        if i > 0 {
            match s.strip_prefix(':') {
                Some(rest) => s = rest,
                None => break,
            }
        }
        let n = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
        total += s[..n].parse::<i64>().ok()? * unit;
        s = &s[n..];
    }
    Some((sign * total, s))
}

fn parse_rule(s: &str) -> Option<((Rule, i64), &str)> {
    let number = |s: &str| -> Option<(u32, usize)> {
        let n = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
        Some((s[..n].parse().ok()?, n))
    };
    let (rule, mut s) = if let Some(s) = s.strip_prefix('J') {
        let (d, n) = number(s)?;
        (Rule::Julian(i64::from(d)), &s[n..])
    } else if let Some(s) = s.strip_prefix('M') {
        let (m, n) = number(s)?;
        let s = s[n..].strip_prefix('.')?;
        let (w, n) = number(s)?;
        let s = s[n..].strip_prefix('.')?;
        let (d, n) = number(s)?;
        (Rule::MonthWeekDay(m, w, d), &s[n..])
    } else {
        let (d, n) = number(s)?;
        (Rule::DayOfYear(i64::from(d)), &s[n..])
    };
    let mut time = 2 * 3600;
    if let Some(rest) = s.strip_prefix('/') {
        (time, s) = parse_hms(rest)?;
    }
    Some(((rule, time), s))
}

fn is_leap(y: i64) -> bool {
    y % 4 == 0 && (y % 100 != 0 || y % 400 == 0)
}

impl Rule {
    /// Returns the day since the epoch on which the rule applies in year `y`.
    fn day(self, y: i64) -> i64 {
        let jan1 = days_from_civil(y, 1, 1);
        match self {
            Self::Julian(d) => jan1 + d - 1 + i64::from(is_leap(y) && d >= 60),
            Self::DayOfYear(d) => jan1 + d,
            Self::MonthWeekDay(m, w, d) => {
                let first = days_from_civil(y, m, 1);
                let first_weekday = (first + 4).rem_euclid(7);
                let mut day = (i64::from(d) - first_weekday).rem_euclid(7) + 7 * i64::from(w.saturating_sub(1));
                let next = if m == 12 { days_from_civil(y + 1, 1, 1) } else { days_from_civil(y, m + 1, 1) };
                if first + day >= next {
                    day -= 7;
                }
                first + day
            }
        }
    }
}

impl PosixTz {
    fn parse(s: &str) -> Option<Self> {
        let s = skip_name(s)?;
        let (offset, s) = parse_hms(s)?;
        let std_offset = -offset;
        if s.is_empty() {
            return Some(Self { std_offset, dst: None });
        }
        let mut s = skip_name(s)?;
        let mut dst_offset = std_offset + 3600;
        if !s.starts_with(',') {
            let (offset, rest) = parse_hms(s)?;
            dst_offset = -offset;
            s = rest;
        }
        let (start, s) = parse_rule(s.strip_prefix(',')?)?;
        let (end, _) = parse_rule(s.strip_prefix(',')?)?;
        Some(Self { std_offset, dst: Some((dst_offset, start, end)) })
    }

    fn offset(&self, secs: i64) -> i64 {
        let Some((dst_offset, (start, start_time), (end, end_time))) = self.dst else {
            return self.std_offset;
        };
        let year = civil(secs).year;
        let start = start.day(year) * 86_400 + start_time - self.std_offset;
        let end = end.day(year) * 86_400 + end_time - dst_offset;
        let is_dst = if start <= end { secs >= start && secs < end } else { secs >= start || secs < end };
        if is_dst { dst_offset } else { self.std_offset }
    }
}
