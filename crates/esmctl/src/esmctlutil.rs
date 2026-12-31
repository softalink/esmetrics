//! `app/vmctl/vmctlutil`
use std::fmt;

use anyhow::{Context, Result};
use esm_util::timeutil::parse_time_msec;

use crate::gotime::{Time, Zone};

/// Prevents an overflow when storing nanoseconds in int64.
const MAX_TIME_MSECS: i64 = i64::MAX / 1_000_000;

/// Parses the time in `s`.
pub fn parse_time(s: &str) -> Result<Time> {
    let msecs = parse_time_msec(s).with_context(|| format!("cannot parse {s}"))?;
    // The storage engine doesn't support negative time.
    Ok(Time::from_unix_millis(msecs.clamp(0, MAX_TIME_MSECS), Zone::Utc))
}

/// Data migration stats.
#[derive(Clone, Debug, Default)]
pub struct Stats {
    /// Precedes `Snapshot stats` for the snapshots of some product.
    pub prefix: &'static str,
    pub filtered: bool,
    pub min_time: i64,
    pub max_time: i64,
    pub samples: u64,
    pub series: u64,
    pub blocks: usize,
    pub skipped_blocks: usize,
}

impl fmt::Display for Stats {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Stats { prefix, min_time, max_time, samples, series, blocks, skipped_blocks, .. } = self;
        let format_time = |msecs: i64| Time::from_unix_millis(msecs / 1000 * 1000, Zone::Local).rfc3339();
        let title = if prefix.is_empty() { "Snapshot stats".to_owned() } else { format!("{prefix} snapshot stats") };
        write!(
            f,
            "{title}:\n  \
             blocks found: {blocks};\n  \
             blocks skipped by time filter: {skipped_blocks};\n  \
             min time: {min_time} ({});\n  \
             max time: {max_time} ({});\n  \
             samples: {samples};\n  \
             series: {series}.",
            format_time(*min_time),
            format_time(*max_time),
        )?;
        if self.filtered {
            f.write_str("\n* Stats numbers are based on blocks meta info and don't account for applied filters.")?;
        }
        Ok(())
    }
}

/// Formats a size with decimal prefixes.
pub fn byte_count_si(b: u64) -> String {
    const UNIT: u64 = 1000;
    if b < UNIT {
        return format!("{b} B");
    }
    let (mut div, mut exp) = (UNIT, 0);
    let mut n = b / UNIT;
    while n >= UNIT {
        div *= UNIT;
        exp += 1;
        n /= UNIT;
    }
    format!("{:.1} {}B", b as f64 / div as f64, char::from(b"kMGTPE"[exp]))
}

/// Parses the optional filters in the RFC 3339 format to Unix milliseconds.
pub fn parse_time_filters(start: &str, end: &str) -> Result<(i64, i64)> {
    let parse = |s: &str| {
        if s.is_empty() {
            return Ok(0);
        }
        Time::parse_rfc3339(s).map(|t| t.unix_millis_truncated()).with_context(|| format!("failed to parse {s:?}"))
    };
    Ok((parse(start)?, parse(end)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn get_time_failure() {
        let f = |s: &str| assert!(parse_time(s).is_err(), "{s}");
        // empty string
        f("");
        // negative time
        f("-292273086-05-16T16:47:06Z");
        // relative duration that resolves to a timestamp before 1970
        f("-9223372036.855");
    }

    #[test]
    fn get_time_success() {
        let f = |s: &str, expected: &str| {
            let expected = Time::parse_rfc3339(expected).unwrap().unix_secs();
            assert_eq!(parse_time(s).unwrap().unix_secs(), expected, "{s}");
        };
        // only year
        f("2019Z", "2019-01-01T00:00:00Z");
        // year and month
        f("2019-01Z", "2019-01-01T00:00:00Z");
        // year and not first month
        f("2019-02Z", "2019-02-01T00:00:00Z");
        // year, month and day
        f("2019-02-01Z", "2019-02-01T00:00:00Z");
        // year, month and not first day
        f("2019-02-10Z", "2019-02-10T00:00:00Z");
        // year, month, day and time
        f("2019-02-02T00Z", "2019-02-02T00:00:00Z");
        // year, month, day and one hour time
        f("2019-02-02T01Z", "2019-02-02T01:00:00Z");
        // time with zero minutes
        f("2019-02-02T01:00Z", "2019-02-02T01:00:00Z");
        // time with one minute
        f("2019-02-02T01:01Z", "2019-02-02T01:01:00Z");
        // time with zero seconds
        f("2019-02-02T01:01:00Z", "2019-02-02T01:01:00Z");
        // timezone with one second
        f("2019-02-02T01:01:01Z", "2019-02-02T01:01:01Z");
        // time with seconds and timezone; Kiev has the offset +03:00 in summer
        f("2019-07-07T20:47:40+03:00", "2019-07-07T17:47:40Z");
        // float timestamp representation
        f("1562529662.324", "2019-07-07T20:01:02.324Z");
        // big timestamp
        f("1223372036855", "2008-10-07T09:33:56.855Z");

        // duration time
        let expected = Time::now(Zone::Utc).add_nanos(-65 * 60 * 1_000_000_000).unix_secs();
        let got = parse_time("1h5m").unwrap().unix_secs();
        assert!((0..=1).contains(&(expected - got).abs()), "got {got}; want {expected}");
    }

    #[test]
    fn formats_byte_counts() {
        for (n, want) in [(0, "0 B"), (999, "999 B"), (1000, "1.0 kB"), (1_550_000, "1.6 MB"), (u64::MAX, "18.4 EB")] {
            assert_eq!(byte_count_si(n), want);
        }
    }
}
