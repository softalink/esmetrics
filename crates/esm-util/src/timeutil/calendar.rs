//! Conversion between days since the Unix epoch and dates, and the compact format of dates in
//! file names.

/// Year, month and day of the given day since the Unix epoch (Howard Hinnant's `civil_from_days`).
pub fn civil_from_days(days: i64) -> (i64, i64, i64) {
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
pub fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let yoe = y.rem_euclid(400);
    let doy = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    y.div_euclid(400) * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468
}

/// The number of days in the given month.
fn days_in_month(year: i64, month: i64) -> i64 {
    let (next_year, next_month) = if month == 12 { (year + 1, 1) } else { (year, month + 1) };
    days_from_civil(next_year, next_month, 1) - days_from_civil(year, month, 1)
}

/// Parses all of `s` as an unsigned decimal number.
pub fn parse_digits(s: &str) -> Option<i64> {
    if s.is_empty() || !s.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

/// Parses the `20060102150405` format. Returns seconds since the Unix epoch.
pub fn parse_compact_date_time(s: &str) -> Option<i64> {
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
pub fn format_compact_date_time(timestamp: i64) -> String {
    let (y, m, d) = civil_from_days(timestamp.div_euclid(24 * 3600));
    let secs = timestamp.rem_euclid(24 * 3600);
    format!("{y:04}{m:02}{d:02}{:02}{:02}{:02}", secs / 3600, secs / 60 % 60, secs % 60)
}
