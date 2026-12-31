//! Ports of tests from `storage_test.go`.
use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use esm_runtime::cgroup;
use esm_testutil::with_go_timeout;
use parking_lot::Mutex;

use super::*;
use crate::go_rand::Rand;
use crate::testutil::*;

mod crash;
mod data_patterns;
mod delete;
mod future;
mod hours;
mod ingest;
mod labels;
mod metrics;
mod snapshots;
mod time_ranges;
mod tsdb_status;
mod without_index;

pub(in crate::storage) use time_ranges::for_various_time_ranges;

const DAY: Duration = Duration::from_secs(24 * 3600);
const RETENTION_31_DAYS: Duration = Duration::from_secs(31 * 24 * 3600);

fn open(dir: &Path) -> Arc<Storage> {
    Storage::must_open(dir, OpenOptions::default())
}

/// Opens a storage, whose sets of metric ids are updated only by the test.
pub(super) fn open_without_watcher(dir: &Path) -> Arc<Storage> {
    let s = open(dir);
    if let Some((stop, watcher)) = s.watcher.lock().take() {
        drop(stop);
        watcher.join().unwrap();
    }
    s
}

/// Runs `f` in 3 threads.
fn run_concurrently(f: impl Fn(i64) + Sync) {
    with_go_timeout(Duration::from_secs(10), || {
        std::thread::scope(|s| {
            for i in 0..3 {
                let f = &f;
                s.spawn(move || f(i));
            }
        });
    });
}

/// Starting a thread is more expensive than a small search.
#[test]
fn threads_are_reused_by_searches_in_multiple_indexes() {
    let dir = tempfile::tempdir().unwrap();
    let s = open(dir.path());
    let tr = time_range(date(2024, 1, 1), date(2024, 4, 30));
    s.add_rows(&generate_metric_rows(&mut Rand::new(1), 100, "metric", tr), DEFAULT_PRECISION_BITS);
    let ids = Mutex::new(HashSet::new());
    for _ in 0..300 {
        let names = s.search_index_dbs(&no_trace(), tr, |_, idb, _| {
            ids.lock().insert(std::thread::current().id());
            std::thread::sleep(Duration::from_micros(100));
            Ok(idb.name().to_string())
        });
        let mut names = names.unwrap();
        names.sort_unstable();
        assert_eq!(names, ["2024_01", "2024_02", "2024_03", "2024_04"]);
    }
    let threads_count = ids.into_inner().len();
    assert!(threads_count <= 4 * cgroup::available_cpus() + 1, "{threads_count}");
    s.must_close();
}
