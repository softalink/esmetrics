//! The max lag of the samples pushed since the previous flush tick.
use std::time::Duration;

use parking_lot::Mutex;

#[derive(Default)]
struct Lags {
    has_accepted: bool,
    accepted_msec: i64,
    dropped_msec: i64,
}

#[derive(Default)]
pub(super) struct FlushLag(Mutex<Lags>);

impl FlushLag {
    /// Records the max lags of samples accepted and dropped by a push.
    pub fn update(&self, has_accepted: bool, accepted_msec: i64, dropped_msec: i64) {
        if !has_accepted && dropped_msec <= 0 {
            return;
        }
        let mut l = self.0.lock();
        if has_accepted {
            l.has_accepted = true;
            l.accepted_msec = l.accepted_msec.max(accepted_msec);
        }
        l.dropped_msec = l.dropped_msec.max(dropped_msec);
    }

    /// Returns how long to wait before flushing the aggregation window, so late samples can
    /// still get into it, and resets the lags. Must be called once per flush tick.
    ///
    /// The delay is the max lag of the accepted samples, or of the dropped ones if none was
    /// accepted (<https://github.com/VictoriaMetrics/VictoriaMetrics/pull/11866>). It is capped
    /// at 90% of the interval, so a growing lag doesn't make the flusher skip ticks
    /// (<https://github.com/VictoriaMetrics/VictoriaMetrics/issues/11811>).
    pub fn take_flush_delay(&self, interval: Duration) -> Duration {
        let l = std::mem::take(&mut *self.0.lock());
        let msec = if l.has_accepted { l.accepted_msec } else { l.dropped_msec };
        Duration::from_millis(msec.max(0).unsigned_abs()).min(interval * 9 / 10)
    }
}
