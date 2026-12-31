//! The fake clock is process-wide, so its test has a binary of its own.
use std::time::Duration;

use esm_runtime::clock::{FakeClock, now_secs, sleep};

#[test]
fn fake_clock_controls_now_and_sleep() {
    let clock = FakeClock::install(5_000_000_000);
    assert_eq!(now_secs(), 5);
    let sleeper = std::thread::spawn(|| {
        sleep(Duration::from_secs(10));
        now_secs()
    });
    while !sleeper.is_finished() {
        clock.advance(Duration::from_secs(1));
        std::thread::yield_now();
    }
    assert!(sleeper.join().unwrap() >= 15);
    drop(clock);
    assert!(now_secs() > 1_700_000_000);
}
