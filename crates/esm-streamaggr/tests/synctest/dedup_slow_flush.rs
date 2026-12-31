// Generated from Go's tests by a script; the rows are unchanged.
use super::{DedupSlowCase, S};

pub fn cases(f: &mut DedupSlowCase, enable_windows: bool) {
    // The first flush at 00:01:00 takes 1.5 intervals, so the flush at 00:02:00 must be skipped.
    // The samples pushed at 00:01:30 and 00:02:36 must be deduplicated together,
    // so only the last one must be flushed at 00:03:00.
    f(
        enable_windows,
        90 * S,
        &["00:00:30", "00:01:30", "00:02:36", "00:03:30", "00:04:30"],
        "00:05:30",
        &[("00:01:00", "00:00:30"), ("00:03:00", "00:02:36"), ("00:04:00", "00:03:30"), ("00:05:00", "00:04:30")],
        1,
        1,
    );

    // The first flush at 00:01:00 takes 2.5 intervals, so the flushes at 00:02:00 and 00:03:00 must be skipped.
    // The samples pushed at 00:02:00, 00:03:00 and 00:03:40 must be deduplicated together,
    // so only the last one must be flushed at 00:04:00.
    f(
        enable_windows,
        150 * S,
        &["00:00:30", "00:02:00", "00:03:00", "00:03:40", "00:04:30"],
        "00:05:30",
        &[("00:01:00", "00:00:30"), ("00:04:00", "00:03:40"), ("00:05:00", "00:04:30")],
        2,
        2,
    );
}
