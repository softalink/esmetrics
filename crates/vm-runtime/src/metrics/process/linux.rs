//! `process_*` metrics from `/proc` and cgroups, see `metrics/process_metrics_linux.go`.
use std::path::Path;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicBool, Ordering};

use super::super::{write_counter_f64, write_counter_u64, write_gauge_u64};

/// See `proc_stat.go` of prometheus/procfs.
const USER_HZ: f64 = 100.0;

/// Values which must be captured at program start.
struct Start {
    time_secs: u64,
    psi: Option<[u64; 6]>,
    cgroup_v2_path: String,
    cpu_stat_path: String,
    throttled_nanos: Option<u64>,
}

static START: LazyLock<Start> = LazyLock::new(|| {
    let (cgroup_v2_path, cpu_stat_path) = cgroup_paths();
    Start {
        time_secs: crate::clock::now_secs(),
        psi: read_psi(&cgroup_v2_path).ok().flatten(),
        throttled_nanos: read_throttled_nanos(&cpu_stat_path).ok().flatten(),
        cgroup_v2_path,
        cpu_stat_path,
    }
});

/// Captures the process start values. Call early at program start.
pub fn init_process_metrics() {
    LazyLock::force(&START);
}

/// Errors are printed directly, since the logger counts its messages in these metrics.
fn report(err: impl std::fmt::Display) {
    eprintln!("ERROR: metrics: {err}");
}

/// Appends the `process_*` metrics of the running process.
pub fn write_process_metrics(out: &mut String) {
    let start = &*START;
    let stat = match std::fs::read_to_string("/proc/self/stat") {
        Ok(s) => s,
        Err(err) => return report(format_args!("cannot open /proc/self/stat: {err}")),
    };
    // Fields are counted from the end of the command name, which is in parentheses.
    let Some((_, tail)) = stat.rsplit_once(") ") else {
        return report("cannot find command in parentheses in /proc/self/stat");
    };
    let fields: Vec<u64> = tail.split_ascii_whitespace().map(|f| f.parse().unwrap_or(0)).collect();
    if fields.len() < 22 {
        return report("cannot parse /proc/self/stat");
    }
    let (minflt, majflt, utime, stime) = (fields[7], fields[9], fields[11], fields[12]);
    let (threads, vsize, rss) = (fields[17], fields[20], fields[21]);
    // SAFETY: sysconf has no preconditions.
    let page_size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) }.max(0) as u64;

    write_counter_f64(out, "process_cpu_seconds_system_total", stime as f64 / USER_HZ);
    write_counter_f64(out, "process_cpu_seconds_total", (utime + stime) as f64 / USER_HZ);
    write_counter_f64(out, "process_cpu_seconds_user_total", utime as f64 / USER_HZ);
    write_counter_u64(out, "process_major_pagefaults_total", majflt);
    write_counter_u64(out, "process_minor_pagefaults_total", minflt);
    write_gauge_u64(out, "process_num_threads", threads);
    write_gauge_u64(out, "process_resident_memory_bytes", rss * page_size);
    write_gauge_u64(out, "process_start_time_seconds", start.time_secs);
    write_gauge_u64(out, "process_virtual_memory_bytes", vsize);
    write_mem_metrics(out);
    write_io_metrics(out);
    write_psi_metrics(out, start);
    write_cpu_throttle_metrics(out, start);
}

fn write_mem_metrics(out: &mut String) {
    let status = match std::fs::read_to_string("/proc/self/status") {
        Ok(s) => s,
        Err(err) => return report(format_args!("cannot determine memory status: {err}")),
    };
    let value = |key: &str| {
        let line = status.lines().find_map(|l| l.strip_prefix(key));
        line.and_then(|l| l.split_ascii_whitespace().next()?.parse::<u64>().ok()).unwrap_or(0) * 1024
    };
    write_gauge_u64(out, "process_virtual_memory_peak_bytes", value("VmPeak:"));
    write_gauge_u64(out, "process_resident_memory_peak_bytes", value("VmHWM:"));
    write_gauge_u64(out, "process_resident_memory_anon_bytes", value("RssAnon:"));
    write_gauge_u64(out, "process_resident_memory_file_bytes", value("RssFile:"));
    write_gauge_u64(out, "process_resident_memory_shared_bytes", value("RssShmem:"));
}

fn write_io_metrics(out: &mut String) {
    static LOGGED: AtomicBool = AtomicBool::new(false);
    let data = std::fs::read_to_string("/proc/self/io").unwrap_or_else(|err| {
        if !LOGGED.swap(true, Ordering::Relaxed) {
            report(format_args!("cannot read process_io_* metrics from \"/proc/self/io\": {err}"));
        }
        String::new()
    });
    let value = |key: &str| data.lines().find_map(|l| l.trim().strip_prefix(key)?.parse::<u64>().ok()).unwrap_or(0);
    write_gauge_u64(out, "process_io_read_bytes_total", value("rchar: "));
    write_gauge_u64(out, "process_io_written_bytes_total", value("wchar: "));
    write_gauge_u64(out, "process_io_read_syscalls_total", value("syscr: "));
    write_gauge_u64(out, "process_io_write_syscalls_total", value("syscw: "));
    write_gauge_u64(out, "process_io_storage_read_bytes_total", value("read_bytes: "));
    write_gauge_u64(out, "process_io_storage_written_bytes_total", value("write_bytes: "));
}

/// `process_max_fds` and `process_open_fds`. Separate, since counting many descriptors is expensive.
pub fn write_fd_metrics(out: &mut String) {
    let open = match std::fs::read_dir("/proc/self/fd") {
        Ok(dir) => dir.count() as u64,
        Err(err) => return report(format_args!("cannot determine open file descriptors count: {err}")),
    };
    let limits = std::fs::read_to_string("/proc/self/limits").unwrap_or_default();
    let soft = limits.lines().find_map(|l| l.strip_prefix("Max open files")?.split_ascii_whitespace().next());
    let max = match soft {
        Some("unlimited") => Some(u64::MAX),
        Some(s) => s.parse().ok(),
        None => None,
    };
    let Some(max) = max else { return report("cannot determine the limit on open file descriptors") };
    write_gauge_u64(out, "process_max_fds", max);
    write_gauge_u64(out, "process_open_fds", open);
}

/// Total stall microseconds: some and full for cpu, io and memory. PSI requires cgroup v2.
fn read_psi(cgroup_path: &str) -> std::io::Result<Option<[u64; 6]>> {
    if cgroup_path.is_empty() {
        return Ok(None);
    }
    let mut totals = [0; 6];
    for (i, name) in ["cpu.pressure", "io.pressure", "memory.pressure"].iter().enumerate() {
        let data = std::fs::read_to_string(Path::new(cgroup_path).join(name))?;
        for line in data.lines() {
            let Some((head, total)) = line.trim().split_once("total=") else { continue };
            let total = total.parse().map_err(std::io::Error::other)?;
            if head.starts_with("some ") {
                totals[2 * i] = total;
            } else if head.starts_with("full ") {
                totals[2 * i + 1] = total;
            }
        }
    }
    Ok(Some(totals))
}

fn write_psi_metrics(out: &mut String, start: &Start) {
    let Some(first) = start.psi else { return };
    let now = match read_psi(&start.cgroup_v2_path) {
        Ok(Some(now)) => now,
        Ok(None) => return,
        Err(err) => return report(format_args!("cannot expose PSI metrics: {err}")),
    };
    let names = [
        "process_pressure_cpu_waiting_seconds_total",
        "process_pressure_cpu_stalled_seconds_total",
        "process_pressure_io_waiting_seconds_total",
        "process_pressure_io_stalled_seconds_total",
        "process_pressure_memory_waiting_seconds_total",
        "process_pressure_memory_stalled_seconds_total",
    ];
    for ((name, now), first) in names.iter().zip(now).zip(first) {
        write_counter_f64(out, name, now.wrapping_sub(first) as f64 / 1e6);
    }
}

/// Returns the cgroup v2 directory and the `cpu.stat` file of the process; empty if unavailable.
fn cgroup_paths() -> (String, String) {
    let Ok(data) = std::fs::read_to_string("/proc/self/cgroup") else { return Default::default() };
    let mountpoint = ["/sys/fs/cgroup", "/sys/fs/cgroup/unified"].into_iter().find(|p| is_cgroup2_mount(p));
    get_cgroup_paths(&data, mountpoint.unwrap_or(""))
}

fn is_cgroup2_mount(path: &str) -> bool {
    let Ok(path) = std::ffi::CString::new(path) else { return false };
    // SAFETY: statfs is a plain C struct, for which all zeroes is a valid value.
    let mut st: libc::statfs = unsafe { std::mem::zeroed() };
    // SAFETY: `path` is NUL-terminated and `st` is a valid out pointer.
    let ok = unsafe { libc::statfs(path.as_ptr(), &raw mut st) } == 0;
    ok && st.f_type == libc::CGROUP2_SUPER_MAGIC
}

fn join(base: &str, rel: &str) -> String {
    let rel = rel.trim_matches('/');
    if rel.is_empty() { base.to_owned() } else { format!("{base}/{rel}") }
}

fn get_cgroup_paths(data: &str, v2_mountpoint: &str) -> (String, String) {
    let mut v2_path = String::new();
    if !v2_mountpoint.is_empty() {
        let rel = data.lines().find_map(|l| l.strip_prefix("0::")).map(str::trim).unwrap_or("");
        if !rel.is_empty() {
            v2_path = join(v2_mountpoint, rel);
        }
    }
    if v2_mountpoint == "/sys/fs/cgroup" {
        if v2_path.is_empty() {
            return Default::default();
        }
        let cpu = format!("{v2_path}/cpu.stat");
        return (v2_path, cpu);
    }
    // Legacy or hybrid cgroups.
    let v1 = data.lines().find_map(|line| {
        let mut parts = line.splitn(3, ':').skip(1);
        let (controllers, path) = (parts.next()?, parts.next()?);
        controllers.split(',').any(|c| c.trim() == "cpu").then(|| path.trim())
    });
    let cpu = match v1 {
        Some(rel) if !rel.is_empty() => format!("{}/cpu.stat", join("/sys/fs/cgroup/cpu", rel)),
        _ => String::new(),
    };
    (v2_path, cpu)
}

fn read_throttled_nanos(path: &str) -> std::io::Result<Option<u64>> {
    if path.is_empty() {
        return Ok(None);
    }
    let data = match std::fs::read_to_string(path) {
        Ok(data) => data,
        // The cpu controller isn't enabled for the cgroup.
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err),
    };
    let mut nanos = 0;
    for line in data.lines() {
        let mut fields = line.split_ascii_whitespace();
        let (Some(key), Some(value), None) = (fields.next(), fields.next(), fields.next()) else { continue };
        let value: u64 = value.parse().map_err(std::io::Error::other)?;
        match key {
            "throttled_usec" => nanos = value * 1000,
            "throttled_time" => nanos = value,
            _ => {}
        }
    }
    Ok(Some(nanos))
}

fn write_cpu_throttle_metrics(out: &mut String, start: &Start) {
    let Some(first) = start.throttled_nanos else { return };
    match read_throttled_nanos(&start.cpu_stat_path) {
        Ok(Some(now)) => {
            let secs = now.wrapping_sub(first) as f64 / 1e9;
            write_counter_f64(out, "process_cgroup_cpu_throttled_seconds_total", secs);
        }
        Ok(None) => {}
        Err(err) => report(format_args!("cannot determine cpu.stat: {err}")),
    }
}
