//! The three periodic tasks of the cache. Go runs a goroutine per ticker; here one thread per cache
//! runs a schedule on the [`esm_runtime::clock`] time, executing the due ticks in time order.
use std::time::Duration;

use esm_util::timeutil::add_jitter_to_duration;

use super::{Generations, MODE_SPLIT, MODE_SWITCHING, MODE_WHOLE, Shared, new_cache, stats_of};

/// Ticks missed by more than this, e.g. during a suspension of the machine, are skipped.
const MAX_CATCH_UP: i64 = 3600 * 1_000_000_000;

struct Ticker {
    period: i64,
    next: i64,
}

impl Ticker {
    fn new(period: Duration, now: i64) -> Self {
        let period = i64::try_from(add_jitter_to_duration(period).as_nanos()).unwrap_or(i64::MAX).max(1);
        Self { period, next: now.saturating_add(period) }
    }
}

#[derive(Clone, Copy)]
enum Task {
    Expire,
    WatchPrev,
    WatchSize,
}

pub(super) struct Schedule {
    /// Rotates the generations.
    expire: Ticker,
    /// Drops the previous cache when it isn't used anymore. Disabled if `None`.
    watch_prev: Option<Ticker>,
    /// Switches to whole mode when the current cache is full.
    watch_size: Ticker,
    /// The share of requests served by `prev` below which it is dropped.
    min_prev_share: f64,
    prev_get_calls: u64,
    curr_get_calls: u64,
    /// The size which the current cache must reach in switching mode.
    switching_bytes_size: u64,
}

impl Schedule {
    pub(super) fn new(expire_duration: Duration, prev_cache_removal_percent: f64) -> Self {
        let now = esm_runtime::clock::now_nanos();
        let min_prev_share = prev_cache_removal_percent / 100.0;
        Self {
            expire: Ticker::new(expire_duration, now),
            watch_prev: (min_prev_share > 0.0).then(|| Ticker::new(Duration::from_secs(60), now)),
            watch_size: Ticker::new(Duration::from_millis(1500), now),
            min_prev_share,
            prev_get_calls: 0,
            curr_get_calls: 0,
            switching_bytes_size: 0,
        }
    }

    /// Returns the task with the earliest deadline together with its ticker.
    fn earliest(&mut self) -> (Task, &mut Ticker) {
        let mut best = (Task::Expire, &mut self.expire);
        if let Some(t) = &mut self.watch_prev
            && t.next < best.1.next
        {
            best = (Task::WatchPrev, t);
        }
        if self.watch_size.next < best.1.next {
            best = (Task::WatchSize, &mut self.watch_size);
        }
        best
    }
}

impl Shared {
    /// Runs the due tasks and returns the next deadline.
    pub(super) fn run_due_tasks(&self) -> i64 {
        let mut schedule = self.schedule.lock();
        loop {
            let now = esm_runtime::clock::now_nanos();
            let (task, ticker) = schedule.earliest();
            // The clock was stepped back.
            if ticker.next.saturating_sub(now) > ticker.period {
                ticker.next = now + ticker.period;
                continue;
            }
            if ticker.next > now {
                return ticker.next;
            }
            ticker.next += ticker.period;
            if now - ticker.next > MAX_CATCH_UP {
                ticker.next = now + ticker.period;
            }
            match task {
                Task::Expire => self.expire(),
                Task::WatchPrev => self.watch_prev(&mut schedule),
                Task::WatchSize => self.watch_size(&mut schedule),
            }
        }
    }

    pub(super) fn expire(&self) {
        let mut h = self.history.lock();
        if self.mode() != MODE_SPLIT {
            return;
        }
        // Reset the previous cache and swap it with the current one.
        let Generations { curr, prev } = self.snapshot();
        self.update_history(&mut h, &prev, Some(&curr));
        h.prev_stats_at_rotation = stats_of(&curr);
        // As in Go, readers aren't blocked while the memory is freed: hide the old `prev` from them,
        // reset it without holding their locks and only then make it current.
        self.modify(|g| g.prev = curr);
        prev.reset();
        self.modify(|g| g.curr = prev);
    }

    fn watch_prev(&self, s: &mut Schedule) {
        let mut h = self.history.lock();
        if self.mode() != MODE_SPLIT {
            return;
        }
        let Generations { curr, prev } = self.snapshot();
        let (cs_prev, cs_curr) = (stats_of(&prev), stats_of(&curr));
        // The requests since the last check; the counters restart after a rotation.
        let delta = |now: u64, before: u64| if now >= before { now - before } else { now };
        let curr_requests = delta(cs_curr.get_calls, s.curr_get_calls);
        let prev_requests = delta(cs_prev.get_calls, s.prev_get_calls);
        s.curr_get_calls = cs_curr.get_calls;
        s.prev_get_calls = cs_prev.get_calls;

        let min_curr_requests = (1.0 / s.min_prev_share) as u64;
        if curr_requests >= min_curr_requests
            && (prev_requests as f64 / curr_requests as f64) < s.min_prev_share
            && cs_prev.entries_count > 0
        {
            // The current cache serves the majority of requests: free the previous one.
            self.update_history(&mut h, &prev, None);
            prev.reset();
        }
    }

    /// When the current cache exceeds 90% of its capacity, it is better to double its size and stop
    /// using the previous cache, since this gives a higher summary capacity:
    ///
    /// 1. switch to switching mode, move `curr` to `prev` and create `curr` of the doubled size;
    /// 2. wait until `curr` is populated with as much data as the old capacity;
    /// 3. switch to whole mode and drop `prev`.
    pub(super) fn watch_size(&self, s: &mut Schedule) {
        let mut h = self.history.lock();
        match self.mode() {
            MODE_SPLIT => {
                let Generations { curr, prev } = self.snapshot();
                let cs = stats_of(&curr);
                if cs.bytes_size < (0.9 * cs.max_bytes_size as f64) as u64 {
                    return;
                }
                s.switching_bytes_size = cs.max_bytes_size;
                self.set_mode(MODE_SWITCHING);
                self.update_history(&mut h, &prev, Some(&curr));
                h.prev_stats_at_rotation = stats_of(&curr);
                // `max_bytes` is used instead of the doubled size of `curr`, since otherwise the
                // saved cache couldn't be loaded with the `max_bytes` limit.
                let doubled = new_cache(self.max_bytes);
                self.modify(|g| *g = Generations { curr: doubled, prev: curr });
                prev.reset();
            }
            MODE_SWITCHING => {
                let Generations { curr, prev } = self.snapshot();
                if stats_of(&curr).bytes_size < s.switching_bytes_size {
                    return;
                }
                self.set_mode(MODE_WHOLE);
                self.update_history(&mut h, &prev, Some(&curr));
                self.modify(|g| g.prev = new_cache(1024));
                h.prev_stats_at_rotation.reset();
                prev.reset();
            }
            _ => {}
        }
    }
}
