//! Ports of `lib/certwatcher/ssl_config_synctest_test.go`. They need a fake clock, which is process-wide.
mod certwatcher {
    use std::path::Path;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

    use esm_auth_lib::certwatcher::{SslConfig, run};
    use esm_runtime::clock::FakeClock;

    const START_NANOS: i64 = 946_684_800 * 1_000_000_000;

    fn must_write_cert_file(path: &Path, content: &str) {
        std::fs::write(path, content).unwrap();
    }

    fn config(path: &Path) -> SslConfig {
        SslConfig::new("", path.to_str().unwrap(), "")
    }

    #[test]
    fn get_config_hash_cached() {
        let clock = FakeClock::install(START_NANOS);
        let dir = tempfile::tempdir().unwrap();
        let cert_path = dir.path().join("cert.pem");
        must_write_cert_file(&cert_path, "cert-v1");

        let sc = config(&cert_path);
        let h1 = sc.config_hash();
        assert_ne!(h1, 0, "config_hash() must return a non-zero hash for existing file content");
        must_write_cert_file(&cert_path, "cert-v2");
        // config_hash must return stale result
        assert_eq!(sc.config_hash(), h1, "config_hash() must return the cached hash within deadline interval");

        // Advance past the deadline window and verify the new content is picked up.
        clock.advance(Duration::from_secs(6));
        assert_ne!(sc.config_hash(), h1, "config_hash() must return an updated hash after the deadline");
    }

    #[test]
    fn cert_watcher_run() {
        let clock = FakeClock::install(START_NANOS);
        let dir = tempfile::tempdir().unwrap();
        let cert_path = dir.path().join("cert.pem");
        must_write_cert_file(&cert_path, "cert-v1");

        let sc = Arc::new(config(&cert_path));
        let updates = Arc::new(AtomicUsize::new(0));
        let (stop, stop_rx) = crossbeam_channel::bounded::<()>(0);
        let (started, started_rx) = crossbeam_channel::bounded(1);
        let watcher = std::thread::spawn({
            let (sc, updates) = (Arc::clone(&sc), Arc::clone(&updates));
            move || {
                // Whatever the watcher hashes first is cached, so it can't see the new content too early.
                sc.config_hash();
                started.send(()).unwrap();
                run(&sc, &stop_rx, || {
                    updates.fetch_add(1, Ordering::SeqCst);
                    Ok(())
                });
            }
        });
        started_rx.recv().unwrap();
        // Lets the watcher start its first interval.
        std::thread::sleep(Duration::from_millis(200));
        must_write_cert_file(&cert_path, "cert-v2");

        // The ticker fires every 10s-11s (10s + up to 1s jitter)
        clock.advance(Duration::from_secs(11));
        let start = Instant::now();
        while updates.load(Ordering::SeqCst) == 0 && start.elapsed() < Duration::from_secs(20) {
            std::thread::sleep(Duration::from_millis(20));
        }
        clock.advance(Duration::from_secs(11));
        std::thread::sleep(Duration::from_millis(1200));
        assert_eq!(updates.load(Ordering::SeqCst), 1, "unexpected number of on_update calls after cert change");

        // A further tick with no additional changes must not call on_update again.
        clock.advance(Duration::from_secs(12));
        std::thread::sleep(Duration::from_millis(1200));
        assert_eq!(
            updates.load(Ordering::SeqCst),
            1,
            "on_update must not be called again when cert content is unchanged"
        );

        drop(stop);
        watcher.join().unwrap();
    }
}
