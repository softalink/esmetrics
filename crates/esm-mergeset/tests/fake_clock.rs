//! It is a separate binary, since the fake clock is process-wide.
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use esm_mergeset::{Table, TableMetrics};
use esm_runtime::clock::FakeClock;

const SECOND: i64 = 1_000_000_000;

/// The background timer sleeps when a test ends. The next test starts at an earlier time.
#[test]
fn items_are_flushed_after_the_clock_is_replaced() {
    let mut prev: Option<(FakeClock, Table)> = None;
    for i in (0..6).rev() {
        // Replace the clock immediately, so the sleeping timer has no time for noticing its absence.
        // The previous table is closed afterwards in order to keep the timer running.
        let prev_table = prev.take().map(|(clock, tb)| {
            drop(clock);
            tb
        });
        let clock = FakeClock::install((1_000_000 + i * 1_000_000) * SECOND);
        let dir = tempfile::tempdir().unwrap();
        let is_read_only = Arc::new(AtomicBool::new(false));
        let tb =
            Table::must_open(dir.path().join("t"), Duration::from_secs(5), None, Duration::ZERO, None, is_read_only);
        drop(prev_table);
        tb.add_items([&b"item"[..]]);
        tb.debug_flush();
        let start = Instant::now();
        loop {
            clock.advance(Duration::from_secs(5));
            let mut m = TableMetrics::default();
            tb.update_metrics(&mut m);
            if m.file_parts_count > 0 {
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(10), "the items aren't flushed to files");
            std::thread::sleep(Duration::from_millis(10));
        }
        // Let the timer fall asleep.
        std::thread::sleep(Duration::from_millis(20));
        prev = Some((clock, tb));
    }
}
