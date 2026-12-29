//! See `metrics/process_metrics_windows.go`.
use std::io;

use windows_sys::Win32::Foundation::FILETIME;
use windows_sys::Win32::System::ProcessStatus::{
    K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessHandleCount, GetProcessTimes};

use super::super::{write_counter_f64, write_counter_u64, write_gauge_u64};
use crate::os::{filetime_ticks, filetime_unix_secs};

/// Does nothing: the system knows the start time.
pub fn init_process_metrics() {}

/// Errors are printed directly, since the logger counts its messages in these metrics.
fn report(what: &str) {
    eprintln!("ERROR: metrics: cannot {what}: {}", io::Error::last_os_error());
}

/// Appends the `process_*` metrics of the running process.
pub fn write_process_metrics(out: &mut String) {
    // SAFETY: the pseudo handle of the process needs no closing.
    let process = unsafe { GetCurrentProcess() };
    let zero = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    let (mut start, mut exit, mut kernel, mut user) = (zero, zero, zero, zero);
    // SAFETY: all the out pointers are valid.
    if unsafe { GetProcessTimes(process, &raw mut start, &raw mut exit, &raw mut kernel, &raw mut user) } == 0 {
        return report("read process times");
    }
    // SAFETY: PROCESS_MEMORY_COUNTERS_EX is a plain C struct, for which all zeroes is a valid value.
    let mut mem: PROCESS_MEMORY_COUNTERS_EX = unsafe { std::mem::zeroed() };
    let size = size_of_val(&mem) as u32;
    // SAFETY: `mem` is a valid out pointer, and `size` is its size. The struct starts with a PROCESS_MEMORY_COUNTERS.
    if unsafe { K32GetProcessMemoryInfo(process, (&raw mut mem).cast::<PROCESS_MEMORY_COUNTERS>(), size) } == 0 {
        return report("read process memory information");
    }
    let secs = |t| filetime_ticks(t) as f64 / 1e7;
    write_counter_f64(out, "process_cpu_seconds_system_total", secs(kernel));
    write_counter_f64(out, "process_cpu_seconds_total", secs(kernel) + secs(user));
    write_counter_f64(out, "process_cpu_seconds_user_total", secs(user));
    write_counter_u64(out, "process_pagefaults_total", u64::from(mem.PageFaultCount));
    write_gauge_u64(out, "process_start_time_seconds", filetime_unix_secs(start));
    write_gauge_u64(out, "process_virtual_memory_bytes", mem.PrivateUsage as u64);
    write_gauge_u64(out, "process_resident_memory_peak_bytes", mem.PeakWorkingSetSize as u64);
    write_gauge_u64(out, "process_resident_memory_bytes", mem.WorkingSetSize as u64);
}

/// `process_max_fds` and `process_open_fds`, which count handles.
pub fn write_fd_metrics(out: &mut String) {
    let mut count = 0;
    // SAFETY: the out pointer is valid, and the pseudo handle of the process needs no closing.
    if unsafe { GetProcessHandleCount(GetCurrentProcess(), &raw mut count) } == 0 {
        return report("determine open file descriptors count");
    }
    write_gauge_u64(out, "process_max_fds", crate::procutil::MAX_HANDLES);
    write_gauge_u64(out, "process_open_fds", u64::from(count));
}
