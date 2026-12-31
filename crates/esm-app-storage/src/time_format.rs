//! Go's text forms of times and durations with a sign.
use std::time::Duration;

use esm_runtime::gofmt::format_duration;
use esm_runtime::tz::civil;

/// `time.Duration(secs*time.Second).String()`, including Go's wrap on overflow.
pub(crate) fn format_seconds_duration(secs: i64) -> String {
    let nanos = secs.wrapping_mul(1_000_000_000);
    let sign = if nanos < 0 { "-" } else { "" };
    format!("{sign}{}", format_duration(Duration::from_nanos(nanos.unsigned_abs())))
}

/// `time.Unix(secs, 0).String()` in the local time zone, e.g. `2006-01-02 15:04:05 +0000 UTC`.
pub(crate) fn format_unix_local(secs: i64) -> String {
    let Some(zone) = esm_runtime::os::local_zone(secs) else {
        // The year is out of range.
        return secs.to_string();
    };
    let t = civil(secs + zone.offset);
    let sign = if zone.offset < 0 { '-' } else { '+' };
    let offset = zone.offset.unsigned_abs() / 60;
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02} {sign}{:02}{:02} {}",
        t.year,
        t.month,
        t.day,
        t.hour,
        t.minute,
        t.second,
        offset / 60,
        offset % 60,
        zone.name
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations() {
        assert_eq!(format_seconds_duration(60), "1m0s");
        assert_eq!(format_seconds_duration(0), "0s");
        assert_eq!(format_seconds_duration(-5), "-5s");
    }
}
