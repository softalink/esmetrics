//! Durations of reads, writes and fsyncs are measured on the monotonic clock. The fake clock
//! is process-wide, so this test has a binary of its own.
use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};

use vm_fs::filestream::{Reader, Writer};
use vm_runtime::clock::FakeClock;

fn durations() -> Vec<String> {
    let mut out = String::new();
    vm_runtime::metrics::write_prometheus(&mut out);
    let is_duration = |l: &&str| l.starts_with("vm_filestream_") && l.contains("_duration_seconds_total");
    out.lines().filter(is_duration).map(str::to_owned).collect()
}

#[test]
fn durations_ignore_wall_clock_steps() {
    let dir = tempfile::tempdir().unwrap();
    let clock = FakeClock::install(1_700_000_000_000_000_000);
    let done = AtomicBool::new(false);
    std::thread::scope(|s| {
        // The wall clock moves all the time, while the monotonic one stands still.
        s.spawn(|| {
            while !done.load(Ordering::Relaxed) {
                clock.step_wall(1_000_000_000);
            }
        });
        for i in 0..200 {
            let path = dir.path().join(i.to_string());
            let mut w = Writer::must_create(&path, false);
            w.write_all(&[1; 1 << 20]).unwrap();
            w.must_flush(true);
            drop(w);
            let mut data = Vec::new();
            Reader::must_open(&path, false).read_to_end(&mut data).unwrap();
            std::fs::remove_file(&path).unwrap();
        }
        done.store(true, Ordering::Relaxed);
    });
    let got = durations();
    assert_eq!(got.len(), 3, "{got:?}");
    assert!(got.iter().all(|l| l.ends_with(" 0")), "{got:?}");
}
