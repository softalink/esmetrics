//! CPU quota, see `lib/cgroup/cpu.go`.
use std::sync::LazyLock;

use super::util::{cgroup_dirs, read_cgroup_sub_path};
use crate::metrics;

struct Cpus {
    host: f64,
    quota: f64,
    available: f64,
    /// The equivalent of `GOMAXPROCS`.
    max_procs: usize,
}

static CPUS: LazyLock<Cpus> = LazyLock::new(detect);

/// The number of CPU cores for the app: the cgroup quota rounded down, unless `GOMAXPROCS` is set.
pub fn available_cpus() -> usize {
    CPUS.max_procs
}

/// `runtime.NumCPU`: the CPUs in the affinity mask of the process.
fn num_cpu() -> usize {
    // SAFETY: cpu_set_t is a plain bit mask, for which all zeroes is a valid value.
    let mut set: libc::cpu_set_t = unsafe { std::mem::zeroed() };
    // SAFETY: the size passed matches the buffer.
    let ok = unsafe { libc::sched_getaffinity(0, size_of::<libc::cpu_set_t>(), &raw mut set) } == 0;
    // SAFETY: the set was filled by the kernel.
    let n = if ok { unsafe { libc::CPU_COUNT(&set) } } else { 0 };
    usize::try_from(n).unwrap_or(0).max(1)
}

fn detect() -> Cpus {
    let num_cpu = num_cpu();
    let online = std::fs::read_to_string("/sys/devices/system/cpu/online").ok();
    let host = online.map(|s| count_cpus(&s)).filter(|&n| n > 0);
    let quota = cpu_quota_generic();
    // Fall back to the online CPUs when the quota is unreadable or unset.
    let effective = if quota < 0.0 { host.map_or(-1.0, |n| n as f64) } else { quota };

    let env = std::env::var("GOMAXPROCS").ok().and_then(|v| v.parse::<usize>().ok()).filter(|&n| n > 0);
    let max_procs = env.unwrap_or_else(|| {
        if effective <= 0.0 {
            return num_cpu;
        }
        let (procs, warning) = procs_from_quota(effective);
        if let Some(warning) = warning {
            crate::warnf!("{warning}");
        }
        procs.min(num_cpu)
    });
    let available = if effective > 0.0 { (num_cpu as f64).min(effective) } else { num_cpu as f64 };
    Cpus { host: host.map_or(num_cpu as f64, |n| n as f64), quota, available, max_procs }
}

inventory::submit! {
    metrics::Init(|| {
        metrics::register_gauge("process_cpu_cores_host", || CPUS.host);
        metrics::register_gauge("process_cpu_cores_cgroup_quota", || CPUS.quota);
        metrics::register_gauge("process_cpu_cores_available", || CPUS.available);
    })
}

/// The CPUs to use under `quota`, and the warning to log if it was rounded down.
fn procs_from_quota(quota: f64) -> (usize, Option<String>) {
    let procs = (quota as usize).max(1);
    let warning = (quota > procs as f64).then(|| {
        format!(
            "rounding CPU quota {quota:.1} to {procs} CPUs for performance reasons - see \
             https://docs.victoriametrics.com/victoriametrics/bestpractices/#kubernetes"
        )
    });
    (procs, warning)
}

/// The cgroup CPU quota in cores; -1 if unreadable, invalid or unset.
fn cpu_quota_generic() -> f64 {
    let v1 = cpu_quota_v1("/sys/fs/cgroup/cpu", "/proc/self/cgroup");
    if v1 > 0.0 {
        return v1;
    }
    match cpu_quota_v2("/sys/fs/cgroup", "/proc/self/cgroup") {
        Ok(q) if q > 0.0 => q,
        _ => -1.0,
    }
}

fn read_i64(path: &std::path::Path) -> Option<i64> {
    std::fs::read_to_string(path).ok()?.trim().parse().ok()
}

fn cpu_quota_v1(sysfs_prefix: &str, cgroup_path: &str) -> f64 {
    let sub_path = read_cgroup_sub_path(cgroup_path, "cpu,");
    let quotas = cgroup_dirs(sysfs_prefix, &sub_path).into_iter().filter_map(|dir| {
        let quota = read_i64(&dir.join("cpu.cfs_quota_us")).filter(|&q| q > 0)?;
        let period = read_i64(&dir.join("cpu.cfs_period_us")).filter(|&p| p > 0)?;
        Some(quota as f64 / period as f64)
    });
    quotas.reduce(f64::min).unwrap_or(-1.0)
}

fn cpu_quota_v2(sysfs_prefix: &str, cgroup_path: &str) -> Result<f64, String> {
    let sub_path = read_cgroup_sub_path(cgroup_path, "");
    let mut min = -1.0;
    for dir in cgroup_dirs(sysfs_prefix, &sub_path) {
        let Ok(data) = std::fs::read_to_string(dir.join("cpu.max")) else { continue };
        let quota =
            parse_cpu_max(data.trim()).map_err(|e| format!("cannot parse cpu.max at {}: {e}", dir.display()))?;
        if quota > 0.0 && (min < 0.0 || quota < min) {
            min = quota;
        }
    }
    Ok(min)
}

/// `<quota> <period>`, see the cgroup v2 documentation of `cpu.max`.
fn parse_cpu_max(data: &str) -> Result<f64, String> {
    let bounds: Vec<&str> = data.split(' ').collect();
    if bounds.len() > 2 {
        return Err(format!("unexpected line format: want 'quota period'; got: {data}"));
    }
    if bounds[0] == "max" {
        return Ok(-1.0);
    }
    let quota: u64 = bounds[0].parse().map_err(|e| format!("cannot parse quota: {e}"))?;
    // The default is "max 100000".
    let period: u64 = match bounds.get(1) {
        Some(p) => p.parse().map_err(|e| format!("cannot parse period: {e}"))?,
        None => 100_000,
    };
    if period == 0 {
        return Err("zero value for period is not allowed".into());
    }
    Ok(quota as f64 / period as f64)
}

/// Counts the CPUs in a list such as `0-3,7`; -1 if it is malformed.
fn count_cpus(data: &str) -> i64 {
    let mut n = 0;
    for s in data.trim().split(',') {
        n += 1;
        let parsed = match s.split_once('-') {
            None => s.parse::<i64>().ok().map(|_| 0),
            Some((a, b)) => a.parse::<i64>().ok().zip(b.parse::<i64>().ok()).map(|(a, b)| b - a),
        };
        match parsed {
            Some(extra) => n += extra,
            None => return -1,
        }
    }
    n
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn count_cpus() {
        for (s, want) in [
            ("", -1),
            ("1", 1),
            ("234", 1),
            ("1,2", 2),
            ("0-1", 2),
            ("0-0", 1),
            ("1-2,3,5-9,200-210", 19),
            ("0-3", 4),
            ("0-6", 7),
        ] {
            assert_eq!(super::count_cpus(s), want, "{s:?}");
        }
    }

    #[test]
    fn warns_when_rounding_the_quota_down() {
        for (quota, want_procs, warns) in [(0.5, 1, false), (1.0, 1, false), (1.5, 1, true), (3.99, 3, true)] {
            let (procs, warning) = procs_from_quota(quota);
            assert_eq!((procs, warning.is_some()), (want_procs, warns), "{quota}");
        }
        assert_eq!(
            procs_from_quota(2.25).1.unwrap(),
            "rounding CPU quota 2.2 to 2 CPUs for performance reasons - see \
             https://docs.victoriametrics.com/victoriametrics/bestpractices/#kubernetes"
        );
    }

    #[test]
    fn get_cpu_quota_v2() {
        for (sys_prefix, cgroup_path, want) in [
            ("testdata/cgroup", "testdata/self/cgroupv2", 2.0),
            ("testdata/cgroup/cpu_unset", "", -1.0),
            ("testdata/cgroup/cpu_onlymax", "", 2.0),
            // systemd slice
            ("testdata/v2slice", "testdata/self/cgroupv2_slice", 2.0),
        ] {
            assert_eq!(cpu_quota_v2(sys_prefix, cgroup_path), Ok(want), "{sys_prefix} {cgroup_path}");
        }
    }

    #[test]
    fn get_cpu_quota_v1() {
        for (sys_prefix, cgroup_path, want) in [
            // docker
            ("testdata/", "testdata/self/cgroup", -1.0),
            ("testdata/cgroup", "testdata/self/cgroup", 0.00002),
            ("testdata/", "testdata/none_existing_folder", -1.0),
            // systemd slice
            ("testdata/v1slice", "testdata/self/cgroupv1_slice", 2.0),
        ] {
            assert_eq!(cpu_quota_v1(sys_prefix, cgroup_path), want, "{sys_prefix} {cgroup_path}");
        }
    }
}
