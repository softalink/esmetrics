//! Ports of tests from `storage_test.go`.
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use super::*;
use crate::go_rand::Rand;
use crate::testutil::*;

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

/// Runs `f` in 3 threads. Go also limits the time of the run by 10 seconds.
fn run_concurrently(f: impl Fn(i64) + Sync) {
    std::thread::scope(|s| {
        for i in 0..3 {
            let f = &f;
            s.spawn(move || f(i));
        }
    });
}
