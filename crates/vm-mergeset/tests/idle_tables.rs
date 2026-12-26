//! Many partitions are open at once, so idle tables must be cheap. Threads are counted for the whole process,
//! so this is a separate binary.
use std::sync::Arc;
use std::time::{Duration, Instant};

use vm_mergeset::{Table, TableMetrics};

fn threads_count() -> usize {
    std::fs::read_dir("/proc/self/task").unwrap().count()
}

fn wait_until(what: &str, f: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while !f() {
        assert!(Instant::now() < deadline, "timeout when waiting until {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn idle_tables_share_a_single_thread() {
    let parent = std::env::temp_dir().join("vm-mergeset");
    std::fs::create_dir_all(&parent).unwrap();
    let dir = tempfile::tempdir_in(parent).unwrap();
    let before = threads_count();
    let second = Duration::from_secs(1);
    let tables: Vec<_> = (0..50)
        .map(|i| Table::must_open(dir.path().join(i.to_string()), second, None, second, None, Arc::default()))
        .collect();
    assert_eq!(threads_count(), before + 1);
    // The periodic tasks have nothing to do.
    std::thread::sleep(Duration::from_millis(2500));
    assert_eq!(threads_count(), before + 1);

    // The background tasks work for all the tables and leave no threads behind them.
    tables.iter().for_each(|tb| tb.add_items([&b"foo"[..]]));
    wait_until("the items are flushed", || {
        let mut m = TableMetrics::default();
        tables.iter().for_each(|tb| tb.update_metrics(&mut m));
        (m.file_items_count, m.inmemory_items_count, m.pending_items) == (50, 0, 0)
    });
    wait_until("the threads exit", || threads_count() == before + 1);
}
