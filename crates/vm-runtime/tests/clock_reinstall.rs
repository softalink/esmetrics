//! A sleeper must not outlive the fake clock it sleeps on. The fake clock is process-wide, so
//! this test has a binary of its own.
use std::sync::mpsc;
use std::time::Duration;

use vm_runtime::clock::{FakeClock, sleep};

#[test]
fn sleep_returns_when_another_clock_replaces_its_own() {
    for round in 0..20 {
        let clock = FakeClock::install(5_000_000_000);
        let (done_tx, done) = mpsc::channel();
        std::thread::spawn(move || {
            sleep(Duration::from_secs(10));
            done_tx.send(()).unwrap();
        });
        // Long enough for the sleeper to be waiting.
        std::thread::sleep(Duration::from_millis(20));
        drop(clock);
        let earlier = FakeClock::install(0);
        let res = done.recv_timeout(Duration::from_secs(5));
        assert!(res.is_ok(), "round {round}: the sleeper waits for the deadline of the dropped clock");
        drop(earlier);
    }
}
