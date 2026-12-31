//! Periodic tasks of a storage. Go runs a goroutine per task; here a single thread runs all of them.
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use crossbeam_channel::RecvTimeoutError;
use esm_cache::workingsetcache::{CACHE_EXPIRE_DURATION, PREV_CACHE_REMOVAL_PERCENT};
use esm_runtime::clock;
use esm_util::fasttime;
use esm_util::timeutil::add_jitter_to_duration;

use super::Storage;

/// Bounds the real time wait, so changes of the fake clock are noticed.
const MAX_WAIT: Duration = Duration::from_secs(2);

#[derive(Clone, Copy)]
enum Task {
    UpdateCurrHourMetricIds,
    UpdateNextDayMetricIds,
    WatchFreeDiskSpace,
    DropOldPartitions,
    RotateTsidCache,
    WatchOldTsids,
}

struct Ticker {
    task: Task,
    period: i64,
    /// The monotonic time in nanoseconds.
    next: i64,
}

/// Tasks with the time of their next run.
pub(super) struct Schedule(Vec<Ticker>);

impl Schedule {
    pub(super) fn new() -> Self {
        let tasks = [
            (Task::UpdateCurrHourMetricIds, Duration::from_secs(10)),
            (Task::UpdateNextDayMetricIds, Duration::from_secs(11)),
            (Task::WatchFreeDiskSpace, Duration::from_secs(1)),
            (Task::DropOldPartitions, Duration::from_secs(60)),
            (Task::RotateTsidCache, *CACHE_EXPIRE_DURATION.get()),
            (Task::WatchOldTsids, Duration::from_secs(60)),
        ];
        let now = clock::monotonic_nanos();
        let new_ticker = |(task, period)| {
            let period = i64::try_from(add_jitter_to_duration(period).as_nanos()).unwrap_or(i64::MAX).max(1);
            Ticker { task, period, next: now.saturating_add(period) }
        };
        Self(tasks.into_iter().map(new_ticker).collect())
    }
}

impl Storage {
    /// Runs the tasks which are due. Returns the time to wait for the next one.
    ///
    /// It lets tests with a fake clock observe the results deterministically.
    #[doc(hidden)]
    pub fn run_due_tasks(&self) -> Duration {
        let mut schedule = self.schedule.lock();
        let now = clock::monotonic_nanos();
        for ticker in &mut schedule.0 {
            if ticker.next <= now {
                self.run_task(ticker.task);
                // Skip missed ticks like time.Ticker does.
                ticker.next = ticker.next.saturating_add(ticker.period).max(now);
            }
        }
        if self.legacy_next_retention_secs() <= 0 && !self.legacy_index_dbs.read().is_empty() {
            self.legacy_must_rotate_index_db(clock::now_secs() as i64);
        }
        let next = schedule.0.iter().map(|ticker| ticker.next).min().unwrap_or(i64::MAX);
        Duration::from_nanos(u64::try_from(next.saturating_sub(clock::monotonic_nanos())).unwrap_or(0))
    }

    fn run_task(&self, task: Task) {
        match task {
            Task::UpdateCurrHourMetricIds => self.update_curr_hour_metric_ids(fasttime::unix_hour()),
            Task::UpdateNextDayMetricIds => self.update_next_day_metric_ids(fasttime::unix_timestamp()),
            Task::WatchFreeDiskSpace => self.update_read_only_mode(),
            Task::DropOldPartitions => {
                if self.tb.drop_partitions_outside_retention() {
                    self.tsid_cache.forget_registrations();
                }
            }
            Task::RotateTsidCache => self.tsid_cache.rotate(),
            Task::WatchOldTsids => {
                let min_share = *PREV_CACHE_REMOVAL_PERCENT.get() / 100.0;
                if min_share > 0.0 {
                    self.tsid_cache.drop_old_series_if_unused(min_share);
                }
            }
        }
    }

    pub(super) fn start_watcher(self: &Arc<Self>) {
        let (stop_tx, stop_rx) = crossbeam_channel::bounded::<()>(0);
        let weak = Arc::downgrade(self);
        let watcher = std::thread::spawn(move || {
            while let Some(s) = weak.upgrade() {
                let wait = s.run_due_tasks().clamp(Duration::from_millis(1), MAX_WAIT);
                drop(s);
                if stop_rx.recv_timeout(wait) != Err(RecvTimeoutError::Timeout) {
                    return;
                }
            }
        });
        *self.watcher.lock() = Some((stop_tx, watcher));
    }

    /// Returns the number of seconds until the next rotation of legacy indexes.
    pub(super) fn legacy_next_retention_secs(&self) -> i64 {
        self.legacy_next_rotation_timestamp.load(Ordering::Relaxed) - fasttime::unix_timestamp() as i64
    }
}
