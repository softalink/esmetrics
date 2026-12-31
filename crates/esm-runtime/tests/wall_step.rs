//! Steps of the system clock must not affect deadlines and elapsed time, which Go measures on
//! the monotonic clock. Each test holds the process-wide fake clock while it runs.
use std::io::Write;
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use esm_runtime::clock::FakeClock;
use esm_runtime::logger;
use esm_runtime::metrics::Counter;
use esm_runtime::ratelimiter::RateLimiter;
use esm_runtime::throttled_warnf;

const START: i64 = 1_700_000_000_000_000_000;
const HOUR: i64 = 3_600_000_000_000;

#[test]
fn rate_limiter_ignores_wall_clock_steps() {
    let clock = FakeClock::install(START);
    let (_stop_tx, stop) = crossbeam_channel::bounded(0);
    let rl = RateLimiter::new(10, Arc::new(Counter::default()), stop);
    rl.register(10);
    clock.step_wall(-HOUR);
    let (done_tx, done) = mpsc::channel();
    std::thread::spawn(move || {
        rl.register(1);
        done_tx.send(()).unwrap();
    });
    // The wait for the next second is one second of real time.
    done.recv_timeout(Duration::from_secs(5)).expect("register waits for the step of the clock too");
}

#[derive(Clone, Default)]
struct Output(Arc<Mutex<Vec<u8>>>);

impl Write for Output {
    fn write(&mut self, p: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(p);
        Ok(p.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn log_throttler_ignores_wall_clock_steps() {
    let clock = FakeClock::install(START);
    let output = Output::default();
    logger::set_output_for_tests(Box::new(output.clone()));
    let lt = logger::with_throttler("wall_step", Duration::from_secs(1));
    for _ in 0..3 {
        throttled_warnf!(lt, "throttled");
    }
    clock.step_wall(-HOUR);
    clock.advance(Duration::from_secs(10));
    throttled_warnf!(lt, "after the step");
    logger::reset_output_for_tests();
    let out = String::from_utf8(output.0.lock().unwrap().clone()).unwrap();
    assert!(out.contains("after the step. (Similar 1 log messages"), "{out}");
}

#[test]
fn metrics_page_ignores_wall_clock_steps() {
    // The start time was taken on the real clock, so the fake one continues from now.
    // Read from the system: the clock of esm-runtime may be the fake one of another test here.
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap();
    let clock = FakeClock::install(i64::try_from(now.as_nanos()).unwrap());
    let uptime = || {
        let mut out = String::new();
        esm_runtime::appmetrics::write_prometheus_metrics(&mut out);
        let value = out.lines().find_map(|l| l.strip_prefix("vm_app_uptime_seconds ")).unwrap();
        value.parse::<u64>().unwrap()
    };
    // Past the cache of a page written before.
    clock.advance(Duration::from_secs(2));
    let before = uptime();
    clock.step_wall(-HOUR);
    clock.advance(Duration::from_secs(2));
    assert_eq!(uptime() - before, 2, "stale page or wrong uptime");
}
