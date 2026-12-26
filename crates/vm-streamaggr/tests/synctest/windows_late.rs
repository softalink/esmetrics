// Generated from Go's tests by a script; the rows are unchanged.
use super::WindowsCase;

pub fn cases(f: &mut WindowsCase, config: &str) {
    // The aggregator starts at 00:01:00, so the flushes happen at 00:02:00, 00:03:00, etc.

    // Samples arrive with a steady 20s lag, so every flush waits 20s for the late samples of the due window.
    // The sample pushed at 00:02:15 belongs to the window ending at 00:02:00 and must be flushed with it at 00:02:20.
    // The sample pushed at 00:02:25 arrives after that flush, so it belongs to the next window.
    f(
        config,
        &[("00:01:30", "00:01:10"), ("00:02:15", "00:01:55"), ("00:02:25", "00:02:05"), ("00:03:10", "00:02:55")],
        "00:03:40",
        &[("00:02:00", 1.0 + 2.0), ("00:03:00", 4.0 + 8.0)],
        0,
    );

    // Samples without lag don't delay the flush at 00:02:00,
    // so the late sample arriving at 00:02:10 after the flush must be dropped as too old.
    // If no samples are accepted since the previous flush, the lag of dropped samples is used for the flush delay,
    // so the late sample arriving at 00:03:10 must be flushed with the window ending at 00:03:00.
    // See https://github.com/VictoriaMetrics/VictoriaMetrics/pull/11866
    f(
        config,
        &[("00:01:30", "00:01:30"), ("00:02:10", "00:01:55"), ("00:03:10", "00:02:55")],
        "00:03:40",
        &[("00:02:00", 1.0), ("00:03:00", 4.0)],
        1,
    );

    // The flush delay is capped at 90% of the interval, so with a 59s lag the flush happens at 00:02:54,
    // and a sample arriving at 00:02:56 must be dropped as too old.
    // Stop before the next flush at 00:03:00, since the stop must not depend on the flush delay.
    f(config, &[("00:01:59", "00:01:00"), ("00:02:56", "00:01:59")], "00:02:58", &[("00:02:00", 1.0)], 1);
}
