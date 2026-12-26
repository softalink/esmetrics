//! Many partitions are open at once, so idle tables must be cheap. Threads are counted for the whole process,
//! so this is a separate binary.
use std::sync::Arc;
use std::time::Duration;

use vm_mergeset::{Table, TableMetrics};

fn threads_count() -> usize {
    std::fs::read_dir("/proc/self/task").unwrap().count()
}

#[test]
fn idle_tables_share_a_single_thread() {
    let dir = tempfile::tempdir().unwrap();
    let before = threads_count();
    let second = Duration::from_secs(1);
    let tables: Vec<_> = (0..50)
        .map(|i| Table::must_open(dir.path().join(i.to_string()), second, None, second, None, Arc::default()))
        .collect();
    assert_eq!(threads_count(), before + 1);
    // The periodic tasks have nothing to do.
    std::thread::sleep(Duration::from_millis(2500));
    let mut m = TableMetrics::default();
    tables.iter().for_each(|tb| tb.update_metrics(&mut m));
    assert_eq!(threads_count(), before + 1);

    // The background tasks work for all the tables and leave no threads behind them.
    tables.iter().for_each(|tb| tb.add_items([&b"foo"[..]]));
    std::thread::sleep(Duration::from_millis(9500));
    let mut m = TableMetrics::default();
    tables.iter().for_each(|tb| tb.update_metrics(&mut m));
    assert_eq!((m.file_items_count, m.inmemory_items_count, m.pending_items), (50, 0, 0));
    assert_eq!(threads_count(), before + 1);
}
