//! The limit on the number of threads. Go doesn't need it.
use super::mem::min_limit;

/// The maximum number of threads and processes in the cgroup, if it is limited.
pub fn get_pids_limit() -> Option<u64> {
    // cgroup v1, and then v2
    let v1 = min_limit("/sys/fs/cgroup/pids", "/proc/self/cgroup", "pids", "pids.max");
    let limit = match v1 {
        Ok(n) if n > 0 => n,
        _ => min_limit("/sys/fs/cgroup", "/proc/self/cgroup", "", "pids.max").unwrap_or(-1),
    };
    u64::try_from(limit).ok().filter(|&n| n > 0)
}
