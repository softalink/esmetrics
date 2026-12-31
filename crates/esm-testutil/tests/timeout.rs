use std::process::Command;
use std::time::{Duration, Instant};

use esm_testutil::with_go_timeout;

const CHILD: &str = "VM_TESTUTIL_CHILD";

/// Runs the given test of this binary in a child process.
fn run_child(test: &str) -> std::process::Output {
    Command::new(std::env::current_exe().unwrap()).args(["--exact", test]).env(CHILD, "1").output().unwrap()
}

#[test]
fn hung_scoped_threads_fail_the_test() {
    if std::env::var_os(CHILD).is_some() {
        with_go_timeout(Duration::from_millis(10), || {
            std::thread::scope(|s| {
                s.spawn(|| std::thread::sleep(Duration::from_secs(60)));
            });
        });
        return;
    }
    let start = Instant::now();
    let output = run_child("hung_scoped_threads_fail_the_test");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "{stderr}");
    assert!(stderr.contains("hung_scoped_threads_fail_the_test: timeout: still running after 10ms"), "{stderr}");
    assert!(start.elapsed() < Duration::from_secs(30));
}

#[test]
fn finished_calls_are_not_aborted() {
    // The limit is long enough for a busy machine.
    let limit = Duration::from_millis(500);
    assert_eq!(with_go_timeout(limit, || 42), 42);
    let panicked = std::panic::catch_unwind(|| with_go_timeout(limit, || panic!("test")));
    assert!(panicked.is_err());
    std::thread::sleep(limit * 2);
}
