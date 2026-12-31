//! Durations of reads, writes and fsyncs are measured on the monotonic clock. The fake clock
//! is process-wide, so this test has a binary of its own.
use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};

use esm_fs::filestream::{Reader, Writer};
use esm_runtime::clock::FakeClock;

fn metrics(part: &str) -> Vec<String> {
    let mut out = String::new();
    esm_runtime::metrics::write_prometheus(&mut out);
    let wanted = |l: &&str| l.starts_with("vm_filestream_") && l.contains(part);
    out.lines().filter(wanted).map(str::to_owned).collect()
}

#[test]
fn durations_ignore_wall_clock_steps() {
    // `.cargo/config.toml` turns fsync off for tests, but this one times it.
    // SAFETY: the only test of this binary, before it starts any thread.
    unsafe { std::env::set_var("DISABLE_FSYNC_FOR_TESTING", "false") };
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
        for i in 0..50 {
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
    assert_eq!(metrics("_fsync_calls_total"), ["vm_filestream_fsync_calls_total 100"]);
    let got = metrics("_duration_seconds_total");
    assert_eq!(got.len(), 3, "{got:?}");
    assert!(got.iter().all(|l| l.ends_with(" 0")), "{got:?}");
}
