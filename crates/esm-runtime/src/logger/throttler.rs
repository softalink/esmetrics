//! `logger.WithThrottler`.
use std::collections::BTreeMap;
use std::fmt::Arguments;
use std::panic::Location;
use std::sync::Arc;
use std::time::Duration;

use parking_lot::Mutex;

use super::{Level, log};

static REGISTRY: Mutex<BTreeMap<String, Arc<LogThrottler>>> = Mutex::new(BTreeMap::new());

/// A logger which drops messages so that about one per `throttle` gets through.
pub struct LogThrottler {
    throttle_nanos: i64,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    /// The time when the next message is free, when two are allowed to go at once.
    next: i64,
    dropped: u64,
}

/// Returns the throttler registered under `name`, creating it if needed.
pub fn with_throttler(name: &str, throttle: Duration) -> Arc<LogThrottler> {
    let throttle_nanos = i64::try_from(throttle.as_nanos()).unwrap_or(i64::MAX);
    let mut registry = REGISTRY.lock();
    let lt = registry
        .entry(name.to_owned())
        .or_insert_with(|| Arc::new(LogThrottler { throttle_nanos, state: Mutex::default() }));
    Arc::clone(lt)
}

impl LogThrottler {
    /// Returns the number of messages dropped so far if one may be logged now.
    ///
    /// Like the one-slot channel of the Go version, it lets two messages through after a quiet period.
    fn admit(&self) -> Option<u64> {
        let now = crate::clock::monotonic_nanos();
        let mut s = self.state.lock();
        if s.next > now.saturating_add(self.throttle_nanos) {
            s.dropped += 1;
            return None;
        }
        s.next = s.next.max(now).saturating_add(self.throttle_nanos);
        Some(std::mem::take(&mut s.dropped))
    }

    #[track_caller]
    fn emit(&self, level: Level, format: &str, args: Arguments<'_>) {
        let caller = Location::caller();
        if let Some(dropped) = self.admit() {
            log(
                level,
                caller.file(),
                caller.line(),
                &format!("{format}. (Similar {{dropped}} log messages were dropped due to throttling)"),
                format_args!("{args}. (Similar {dropped} log messages were dropped due to throttling)"),
            );
        }
    }

    /// Use [`crate::throttled_errorf!`], which passes the format string of `args` as `format`.
    #[track_caller]
    pub fn errorf(&self, format: &str, args: Arguments<'_>) {
        self.emit(Level::Error, format, args);
    }

    /// Use [`crate::throttled_warnf!`], which passes the format string of `args` as `format`.
    #[track_caller]
    pub fn warnf(&self, format: &str, args: Arguments<'_>) {
        self.emit(Level::Warn, format, args);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drops_bursts() {
        let lt = with_throttler("test_drops_bursts", Duration::from_secs(3600));
        assert_eq!([lt.admit(), lt.admit(), lt.admit(), lt.admit()], [Some(0), Some(0), None, None]);
        assert_eq!(lt.state.lock().dropped, 2);
    }
}
