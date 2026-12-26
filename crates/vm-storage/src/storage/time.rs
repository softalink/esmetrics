//! Time ranges, and conversion of timestamps to partition names and human-readable strings.
use anyhow::{Result, bail};

/// Zero date and zero time range are used to force global index search.
pub const GLOBAL_INDEX_DATE: u64 = 0;
/// See [`GLOBAL_INDEX_DATE`].
pub const GLOBAL_INDEX_TIME_RANGE: TimeRange = TimeRange { min_timestamp: 0, max_timestamp: 0 };

pub const MSEC_PER_DAY: i64 = 24 * 3600 * 1000;
pub const MSEC_PER_HOUR: i64 = 3600 * 1000;

/// The minimum allowed sample timestamp: the first millisecond of the second day of the Unix epoch.
///
/// The first day is reserved, since zero date and zero time range indicate the global index search.
/// Negative timestamps aren't supported.
pub const MIN_UNIX_MILLI: i64 = MSEC_PER_DAY;

/// The maximum allowed sample timestamp: 2262-03-31T23:59:59.999Z.
///
/// It is the last millisecond of the last complete partition, which can be expressed as `i64` nanoseconds.
pub const MAX_UNIX_MILLI: i64 = 9_222_422_399_999;

/// Year, month and day of the given day since the Unix epoch (Howard Hinnant's `civil_from_days`).
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, doy - (153 * mp + 2) / 5 + 1)
}

/// Days since the Unix epoch of the given date; the inverse of [`civil_from_days`].
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let yoe = y.rem_euclid(400);
    let doy = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    y.div_euclid(400) * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468
}

/// The number of days in the given month.
fn days_in_month(year: i64, month: i64) -> i64 {
    let (next_year, next_month) = next_month(year, month);
    days_from_civil(next_year, next_month, 1) - days_from_civil(year, month, 1)
}

fn next_month(year: i64, month: i64) -> (i64, i64) {
    if month == 12 { (year + 1, 1) } else { (year, month + 1) }
}

/// Returns human-readable representation of `date`, which is in days since the Unix epoch.
pub fn date_to_string(date: u64) -> String {
    if date == GLOBAL_INDEX_DATE {
        return "[entire retention period]".to_owned();
    }
    let (y, m, d) = civil_from_days(date as i64);
    format!("{y:04}-{m:02}-{d:02}")
}

/// Returns true if `timestamp` in seconds is within the first hour of the day.
pub fn is_first_hour_of_day(timestamp: u64) -> bool {
    (timestamp / 3600).is_multiple_of(24)
}

/// Converts `timestamp` in milliseconds to human-readable format.
pub fn timestamp_to_human_readable_format(timestamp: i64) -> String {
    let (y, m, d) = civil_from_days(timestamp.div_euclid(MSEC_PER_DAY));
    let ms = timestamp.rem_euclid(MSEC_PER_DAY);
    let (hour, min, sec) = (ms / MSEC_PER_HOUR, ms / 60_000 % 60, ms / 1000 % 60);
    let frac = match ms % 1000 {
        0 => String::new(),
        n => format!(".{n:03}").trim_end_matches('0').to_owned(),
    };
    format!("{y:04}-{m:02}-{d:02}T{hour:02}:{min:02}:{sec:02}{frac}Z")
}

/// Returns the name of the partition for `timestamp` in milliseconds.
pub fn timestamp_to_partition_name(timestamp: i64) -> String {
    let (y, m, _) = civil_from_days(timestamp.div_euclid(MSEC_PER_DAY));
    format!("{y:04}_{m:02}")
}

/// Parses all of `s` as an unsigned decimal number.
fn parse_digits(s: &str) -> Option<i64> {
    if s.is_empty() || !s.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

/// Parses the `20060102150405` format. Returns seconds since the Unix epoch.
pub(crate) fn parse_compact_date_time(s: &str) -> Option<i64> {
    if s.len() != 14 || !s.is_ascii() {
        return None;
    }
    let field = |start: usize, len: usize, min: i64, max: i64| {
        parse_digits(&s[start..start + len]).filter(|v| (min..=max).contains(v))
    };
    let (year, month) = (field(0, 4, 0, 9999)?, field(4, 2, 1, 12)?);
    let day = field(6, 2, 1, days_in_month(year, month))?;
    let secs = field(8, 2, 0, 23)? * 3600 + field(10, 2, 0, 59)? * 60 + field(12, 2, 0, 59)?;
    Some(days_from_civil(year, month, day) * 24 * 3600 + secs)
}

/// Formats `timestamp` in seconds since the Unix epoch as `20060102150405`.
pub(crate) fn format_compact_date_time(timestamp: i64) -> String {
    let (y, m, d) = civil_from_days(timestamp.div_euclid(24 * 3600));
    let secs = timestamp.rem_euclid(24 * 3600);
    format!("{y:04}{m:02}{d:02}{:02}{:02}{:02}", secs / 3600, secs / 60 % 60, secs % 60)
}

/// Parses the `20060102150405.000` format used in names of old parts. Returns milliseconds.
pub(super) fn from_user_readable_timestamp(s: &str) -> Result<i64> {
    let parsed = s.split_once('.').and_then(|(date_time, msecs)| {
        let msecs = parse_digits(msecs).filter(|_| msecs.len() == 3)?;
        Some(parse_compact_date_time(date_time)? * 1000 + msecs)
    });
    match parsed {
        Some(timestamp) => Ok(timestamp),
        None => bail!("cannot parse {s:?} as \"20060102150405.000\""),
    }
}

/// An inclusive range of timestamps in milliseconds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct TimeRange {
    pub min_timestamp: i64,
    pub max_timestamp: i64,
}

impl TimeRange {
    /// Returns the inclusive range of dates.
    pub fn date_range(&self) -> (u64, u64) {
        let min_date = self.min_timestamp as u64 / MSEC_PER_DAY as u64;
        // The sample at max_timestamp must be included, see
        // https://prometheus.io/docs/prometheus/latest/querying/api/#range-queries
        let max_date = self.max_timestamp as u64 / MSEC_PER_DAY as u64;
        (min_date, max_date.max(min_date))
    }

    /// Returns the time range of the partition with the given name.
    pub fn from_partition_name(name: &str) -> Result<Self> {
        let parsed = name.split_once('_').filter(|(y, m)| y.len() == 4 && m.len() == 2).and_then(|(y, m)| {
            let month = parse_digits(m).filter(|m| (1..=12).contains(m))?;
            Some(Self::from_month(parse_digits(y)?, month))
        });
        match parsed {
            Some(tr) => Ok(tr),
            None => bail!("cannot parse partition name {name:?}: it must match \"YYYY_MM\" format"),
        }
    }

    /// Returns the time range of the partition for `timestamp` in milliseconds.
    pub fn from_partition_timestamp(timestamp: i64) -> Self {
        let (y, m, _) = civil_from_days(timestamp.div_euclid(MSEC_PER_DAY));
        Self::from_month(y, m)
    }

    fn from_month(year: i64, month: i64) -> Self {
        let (next_year, next_month) = next_month(year, month);
        Self {
            min_timestamp: days_from_civil(year, month, 1) * MSEC_PER_DAY,
            max_timestamp: days_from_civil(next_year, next_month, 1) * MSEC_PER_DAY - 1,
        }
    }

    pub fn overlaps_with(&self, v: TimeRange) -> bool {
        self.min_timestamp <= v.max_timestamp && self.max_timestamp >= v.min_timestamp
    }

    pub fn contains(&self, timestamp: i64) -> bool {
        self.min_timestamp <= timestamp && timestamp <= self.max_timestamp
    }
}

impl std::fmt::Display for TimeRange {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if *self == GLOBAL_INDEX_TIME_RANGE {
            return f.write_str("[entire retention period]");
        }
        let start = timestamp_to_human_readable_format(self.min_timestamp);
        let end = timestamp_to_human_readable_format(self.max_timestamp);
        write!(f, "[{start}..{end}]")
    }
}

#[cfg(test)]
mod tests;
