//! The limit on the number of threads. Go doesn't need it.
use super::mem::min_limit;

/// The maximum number of threads and processes in the cgroup, if it is limited.
pub fn get_pids_limit() -> Option<u64> {
    pids_limit("/sys/fs/cgroup/pids", "/sys/fs/cgroup", "/proc/self/cgroup")
}

fn pids_limit(v1_prefix: &str, v2_prefix: &str, cgroup_path: &str) -> Option<u64> {
    let limit = match min_limit(v1_prefix, cgroup_path, "pids", "pids.max") {
        Ok(n) if n > 0 => n,
        _ => min_limit(v2_prefix, cgroup_path, "", "pids.max").unwrap_or(-1),
    };
    u64::try_from(limit).ok().filter(|&n| n > 0)
}

#[cfg(test)]
mod tests {
    #[test]
    fn pids_limit() {
        const MISSING: &str = "testdata/nonexistent";
        for (v1_prefix, v2_prefix, cgroup_path, want) in [
            // The limit of a parent is lower than the one of the cgroup.
            ("testdata/v1slice", MISSING, "testdata/self/cgroupv1_slice", Some(500)),
            (MISSING, "testdata/v2slice", "testdata/self/cgroupv2_slice", Some(300)),
            // There is only "max".
            ("testdata/cgroup", MISSING, "testdata/self/cgroup", None),
            (MISSING, "testdata/cgroup", "testdata/self/cgroupv2", None),
            // Unknown
            (MISSING, MISSING, "testdata/self/cgroupv2_slice", None),
            (MISSING, MISSING, MISSING, None),
        ] {
            assert_eq!(super::pids_limit(v1_prefix, v2_prefix, cgroup_path), want, "{v1_prefix} {v2_prefix}");
        }
    }
}
