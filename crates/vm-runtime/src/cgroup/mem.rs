//! Memory limits, see `lib/cgroup/mem.go`.
use std::sync::atomic::{AtomicI64, Ordering};

use super::util::{cgroup_dirs, grep_first_match, read_cgroup_sub_path};

static GOGC: AtomicI64 = AtomicI64::new(0);

/// The `GOGC` value reported in `vm_gogc`. Rust has no garbage collector to tune.
pub fn get_gogc() -> i64 {
    GOGC.load(Ordering::Relaxed)
}

/// Records `gogc`, unless the `GOGC` environment variable overrides it.
pub fn set_gogc(gogc: i64) {
    let env = std::env::var("GOGC").ok().filter(|v| !v.is_empty());
    let gogc = env.map_or(gogc, |v| v.parse::<f64>().unwrap_or(100.0) as i64);
    GOGC.store(gogc, Ordering::Relaxed);
}

/// The cgroup memory limit in bytes; 0 if unknown or unlimited.
pub fn get_memory_limit() -> i64 {
    // cgroup v1
    match min_limit("/sys/fs/cgroup/memory", "/proc/self/cgroup", "memory", "memory.limit_in_bytes") {
        Ok(n) if n > 0 => n,
        // cgroup v2
        _ => min_limit("/sys/fs/cgroup", "/proc/self/cgroup", "", "memory.max").map_or(0, |n| n.max(0)),
    }
}

/// The smallest limit up the hierarchy; -1 if there is none.
pub(super) fn min_limit(
    sysfs_prefix: &str,
    cgroup_path: &str,
    grep_line: &str,
    stat_name: &str,
) -> Result<i64, String> {
    let sub_path = read_cgroup_sub_path(cgroup_path, grep_line);
    let mut min = -1;
    for dir in cgroup_dirs(sysfs_prefix, &sub_path) {
        let Ok(data) = std::fs::read_to_string(dir.join(stat_name)) else { continue };
        let s = data.trim();
        if s == "max" {
            continue;
        }
        let n = s.parse().map_err(|e| format!("cannot parse {stat_name} at {}: {e}", dir.display()))?;
        let n = normalize_memory_limit_v1(n);
        if n > 0 && (min < 0 || n < min) {
            min = n;
        }
    }
    Ok(min)
}

/// `hierarchical_memory_limit` of cgroup v1; 0 if unknown.
pub fn get_hierarchical_memory_limit() -> i64 {
    hierarchical_memory_limit("/sys/fs/cgroup/memory", "/proc/self/cgroup").unwrap_or(0)
}

fn hierarchical_memory_limit(sysfs_prefix: &str, cgroup_path: &str) -> Result<i64, String> {
    let sub_path = read_cgroup_sub_path(cgroup_path, "memory");
    let (mut found, mut min) = (false, 0);
    for dir in cgroup_dirs(sysfs_prefix, &sub_path) {
        let Ok(data) = std::fs::read_to_string(dir.join("memory.stat")) else { continue };
        found = true;
        let Some(value) = grep_first_match(&data, "hierarchical_memory_limit", 1, ' ') else { continue };
        let n =
            value.parse().map_err(|e| format!("cannot parse hierarchical_memory_limit at {}: {e}", dir.display()))?;
        let n = normalize_memory_limit_v1(n);
        if n > 0 && (min == 0 || n < min) {
            min = n;
        }
    }
    if !found {
        return Err(format!("cannot find memory.stat for {sub_path:?} at {sysfs_prefix:?}"));
    }
    Ok(min)
}

/// cgroup v1 reports unlimited as `i64::MAX` rounded down to the page size.
fn normalize_memory_limit_v1(n: i64) -> i64 {
    // SAFETY: sysconf has no preconditions.
    let page_size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) }.max(1);
    let no_limit = i64::MAX / page_size * page_size;
    if n <= 0 || n >= no_limit { 0 } else { n }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn get_hierarchical_memory_limit_success() {
        for (sys_path, cgroup_path, want) in
            [("testdata/", "testdata/self/cgroup", 16), ("testdata/cgroup", "testdata/self/cgroup", 120)]
        {
            assert_eq!(hierarchical_memory_limit(sys_path, cgroup_path), Ok(want), "{sys_path}");
        }
    }

    #[test]
    fn get_mem_limit() {
        for (sys_prefix, cgroup_path, grep_line, stat_name, want) in [
            ("testdata/", "testdata/self/cgroup", "memory", "memory.limit_in_bytes", -1),
            ("testdata/cgroup", "testdata/self/cgroup", "memory", "memory.limit_in_bytes", 523372036854771712),
            ("testdata/", "testdata/none_existing_folder", "memory", "memory.limit_in_bytes", -1),
            // cgroup v1 systemd slice
            ("testdata/v1slice", "testdata/self/cgroupv1_slice", "memory", "memory.limit_in_bytes", 1073741824),
            // cgroup v2
            ("testdata/cgroup", "testdata/self/cgroupv2", "", "memory.max", 523372036854771712),
            // cgroup v2 systemd slice
            ("testdata/v2slice", "testdata/self/cgroupv2_slice", "", "memory.max", 1073741824),
        ] {
            let got = min_limit(sys_prefix, cgroup_path, grep_line, stat_name);
            assert_eq!(got, Ok(want), "{sys_prefix} {stat_name}");
        }
    }

    #[test]
    fn get_hierarchical_memory_limit_failure() {
        assert!(hierarchical_memory_limit("testdata/", "testdata/none_existing_folder").is_err());
    }

    #[test]
    fn normalize_memory_limit_v1() {
        // SAFETY: sysconf has no preconditions.
        let page_size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
        for (limit, want) in [
            // finite
            (1073741824, 1073741824),
            // zero
            (0, 0),
            // negative
            (-1, 0),
            // unlimited
            (i64::MAX & !(page_size - 1), 0),
            // max
            (i64::MAX, 0),
        ] {
            assert_eq!(super::normalize_memory_limit_v1(limit), want, "{limit}");
        }
    }
}
