//! What the importer has done.
use std::fmt;
use std::time::Duration;

use vm_runtime::clock;
use vm_runtime::gofmt::format_duration;

use crate::vmctlutil::byte_count_si;

pub struct Stats {
    pub samples: u64,
    pub bytes: u64,
    pub requests: u64,
    pub retries: u64,
    /// In monotonic nanoseconds.
    start_time: i64,
    pub idle: Duration,
}

impl Stats {
    pub fn new() -> Stats {
        let start_time = clock::monotonic_nanos();
        Stats { samples: 0, bytes: 0, requests: 0, retries: 0, start_time, idle: Duration::ZERO }
    }
}

/// The time since `start` in monotonic nanoseconds.
pub fn since(start: i64) -> Duration {
    Duration::from_nanos((clock::monotonic_nanos() - start).max(0).unsigned_abs())
}

impl fmt::Display for Stats {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let total = since(self.start_time);
        let per_second = |n: u64| if total.is_zero() { 0.0 } else { n as f64 / total.as_secs_f64() };
        write!(
            f,
            "VictoriaMetrics importer stats:\n  \
             idle duration: {};\n  \
             time spent while importing: {};\n  \
             total samples: {};\n  \
             samples/s: {:.2};\n  \
             total bytes: {};\n  \
             bytes/s: {};\n  \
             import requests: {};\n  \
             import requests retries: {};",
            format_duration(self.idle),
            format_duration(total),
            self.samples,
            per_second(self.samples),
            byte_count_si(self.bytes),
            byte_count_si(per_second(self.bytes) as u64),
            self.requests,
            self.retries,
        )
    }
}
