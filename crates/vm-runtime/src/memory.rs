//! `lib/memory`: how much memory caches may use.
use std::sync::LazyLock;

use parking_lot::Mutex;

use crate::flagutil::{AnyFlag, Bytes};
use crate::{cgroup, flag, metrics};

flag!(
    ALLOWED_PERCENT: f64,
    "memory.allowedPercent",
    60.0,
    "Allowed percent of system memory VictoriaMetrics caches may occupy. See also -memory.allowedBytes. Too low a value may increase cache miss rate usually resulting in higher CPU and disk IO usage. Too high a value may evict too much data from the OS page cache which will result in higher disk IO usage"
);
flag!(
    ALLOWED_BYTES: Bytes,
    "memory.allowedBytes",
    Bytes::new(0),
    "Allowed size of system memory VictoriaMetrics caches may occupy. This option overrides -memory.allowedPercent if set to a non-zero value. Too low a value may increase the cache miss rate usually resulting in higher CPU and disk IO usage. Too high a value may evict too much data from the OS page cache resulting in higher disk IO usage. The process may behave unexpectedly if this flag is set too small (e.g., 1 byte)."
);

struct Host {
    limit: usize,
    host: f64,
    cgroup: f64,
}

static HOST: LazyLock<Host> = LazyLock::new(|| {
    // SAFETY: sysinfo is a plain C struct, for which all zeroes is a valid value.
    let mut si: libc::sysinfo = unsafe { std::mem::zeroed() };
    // SAFETY: `si` is a valid out pointer.
    if unsafe { libc::sysinfo(&raw mut si) } != 0 {
        crate::panicf!("FATAL: error in syscall.Sysinfo: {}", std::io::Error::last_os_error());
    }
    let total = u64::from(si.mem_unit).saturating_mul(si.totalram).min(isize::MAX as u64) as usize;
    let mut mem = cgroup::get_memory_limit();
    if mem <= 0 || mem as usize > total {
        let hierarchical = cgroup::get_hierarchical_memory_limit();
        if hierarchical > 0 {
            mem = hierarchical;
        }
    }
    let limit = if mem <= 0 || mem as usize > total { total } else { mem as usize };
    Host { limit, host: total as f64, cgroup: if mem > 0 { mem as f64 } else { -1.0 } }
});

struct Split {
    allowed: usize,
    remaining: usize,
}

static SPLIT: LazyLock<Split> = LazyLock::new(|| {
    let limit = HOST.limit;
    let bytes = ALLOWED_BYTES.get();
    if bytes.n <= 0 {
        let percent = *ALLOWED_PERCENT.get();
        if !(1.0..=100.0).contains(&percent) {
            crate::fatalf!("FATAL: -memory.allowedPercent must be in the range [1...100]; got {percent}");
        }
        let allowed = (limit as f64 * (percent / 100.0)) as usize;
        let remaining = limit.saturating_sub(allowed);
        if remaining == 0 {
            crate::fatalf!(
                "BUG: remaining memory {remaining} bytes cannot be less than or equal to zero, detected system memory limit {limit} bytes, -memory.allowedPercent={percent}"
            );
        }
        crate::infof!(
            "limiting caches to {allowed} bytes, leaving {remaining} bytes to the OS according to -memory.allowedPercent={percent}, system memory limit {limit} bytes"
        );
        return Split { allowed, remaining };
    }
    let allowed = bytes.int_n().max(0) as usize;
    if allowed < 1024 * 1024 {
        crate::warnf!(
            "allowed memory {allowed} bytes set by -memory.allowedBytes is low. The process may behave unexpectedly."
        );
    }
    let flag_value = ALLOWED_BYTES.value_string();
    let remaining = limit.saturating_sub(allowed);
    if remaining == 0 {
        crate::fatalf!(
            "FATAL: remaining memory {remaining} bytes cannot be less than or equal to zero, detected system memory limit {limit} bytes, -memory.allowedBytes={flag_value}"
        );
    }
    crate::infof!(
        "limiting caches to {allowed} bytes, leaving {remaining} bytes to the OS according to -memory.allowedBytes={flag_value}, system memory limit {limit} bytes"
    );
    Split { allowed, remaining }
});

/// The amount of memory the app may use. Call only after flag parsing.
pub fn allowed() -> usize {
    SPLIT.allowed
}

/// The amount of memory left to the OS. Call only after flag parsing.
pub fn remaining() -> usize {
    SPLIT.remaining
}

/// Limits the memory taken by its users to a maximum size.
pub struct Limiter {
    max_size: u64,
    usage: Mutex<u64>,
}

impl Limiter {
    pub fn new(max_size: u64) -> Self {
        Self { max_size, usage: Mutex::new(0) }
    }

    /// Obtains `n` bytes. Returns false if this would exceed the limit.
    #[must_use]
    pub fn get(&self, n: u64) -> bool {
        let mut usage = self.usage.lock();
        let ok = n <= self.max_size && self.max_size - n >= *usage;
        if ok {
            *usage += n;
        }
        ok
    }

    /// Returns `n` bytes obtained with [`Self::get`].
    pub fn put(&self, n: u64) {
        let mut usage = self.usage.lock();
        match usage.checked_sub(n) {
            Some(rest) => *usage = rest,
            None => crate::panicf!("BUG: n={} cannot exceed {}", n, *usage),
        }
    }
}

inventory::submit! {
    metrics::Init(|| {
        metrics::register_gauge("process_memory_limit_bytes", || HOST.limit as f64);
        metrics::register_gauge("process_memory_host_bytes", || HOST.host);
        metrics::register_gauge("process_memory_cgroup_bytes", || HOST.cgroup);
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn limiter() {
        let ml = super::Limiter::new(100);
        let usage = || *ml.usage.lock();

        // Allocate memory
        assert!(ml.get(10), "cannot get 10 out of 100 bytes");
        assert_eq!(usage(), 10);
        assert!(ml.get(20), "cannot get 20 out of 90 bytes");
        assert_eq!(usage(), 30);
        assert!(!ml.get(1000), "unexpected get for 1000 bytes");
        assert_eq!(usage(), 30);
        assert!(!ml.get(71), "unexpected get for 71 bytes");
        assert_eq!(usage(), 30);
        assert!(ml.get(70), "cannot get 70 bytes");
        assert_eq!(usage(), 100);

        // Return memory back
        ml.put(10);
        ml.put(70);
        assert_eq!(usage(), 20);
        assert!(ml.get(30), "cannot get 30 bytes");
        ml.put(50);
        assert_eq!(usage(), 0);
    }

    #[test]
    fn splits_the_memory_limit() {
        assert!(super::allowed() > 0 && super::remaining() > 0);
        assert_eq!(super::allowed() + super::remaining(), super::HOST.limit);
    }
}
