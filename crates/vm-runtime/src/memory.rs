//! `lib/memory`: how much memory caches may use.
use std::sync::LazyLock;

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
    fn splits_the_memory_limit() {
        assert!(super::allowed() > 0 && super::remaining() > 0);
        assert_eq!(super::allowed() + super::remaining(), super::HOST.limit);
    }
}
