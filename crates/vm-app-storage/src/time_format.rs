//! Go's text forms of times and durations with a sign.
use std::ffi::CStr;
use std::time::Duration;

use vm_runtime::gofmt::format_duration;

/// `time.Duration(secs*time.Second).String()`, including Go's wrap on overflow.
pub(crate) fn format_seconds_duration(secs: i64) -> String {
    let nanos = secs.wrapping_mul(1_000_000_000);
    let sign = if nanos < 0 { "-" } else { "" };
    format!("{sign}{}", format_duration(Duration::from_nanos(nanos.unsigned_abs())))
}

/// `time.Unix(secs, 0).String()` in the local time zone, e.g. `2006-01-02 15:04:05 +0000 UTC`.
pub(crate) fn format_unix_local(secs: i64) -> String {
    let time = secs as libc::time_t;
    // SAFETY: an all-zero `tm` is valid: its only pointer may be null.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    // SAFETY: both pointers are valid for the duration of the call.
    if unsafe { libc::localtime_r(&time, &mut tm) }.is_null() {
        // The year doesn't fit into `tm`.
        return secs.to_string();
    }
    let zone = if tm.tm_zone.is_null() {
        String::new()
    } else {
        // SAFETY: a non-null `tm_zone` set by `localtime_r` is a NUL-terminated string.
        unsafe { CStr::from_ptr(tm.tm_zone) }.to_string_lossy().into_owned()
    };
    let offset = tm.tm_gmtoff;
    let sign = if offset < 0 { '-' } else { '+' };
    let offset = offset.unsigned_abs() / 60;
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02} {sign}{:02}{:02} {zone}",
        i64::from(tm.tm_year) + 1900,
        tm.tm_mon + 1,
        tm.tm_mday,
        tm.tm_hour,
        tm.tm_min,
        tm.tm_sec,
        offset / 60,
        offset % 60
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
