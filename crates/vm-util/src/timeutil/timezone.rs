use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};

static OFFSET_NSECS: AtomicI64 = AtomicI64::new(0);
/// The unix time of the next refresh, since the offset changes with DST.
static NEXT_UPDATE: AtomicU64 = AtomicU64::new(0);

/// Returns the local timezone offset in nanoseconds. It is refreshed every 5 seconds.
pub fn get_local_timezone_offset_nsecs() -> i64 {
    let now = crate::fasttime::unix_timestamp();
    if now >= NEXT_UPDATE.load(Ordering::Acquire) {
        OFFSET_NSECS.store(current_offset_secs(now as i64) * 1_000_000_000, Ordering::Relaxed);
        NEXT_UPDATE.store(now + 5, Ordering::Release);
    }
    OFFSET_NSECS.load(Ordering::Relaxed)
}

fn current_offset_secs(now: i64) -> i64 {
    let t: libc::time_t = now;
    // SAFETY: `tm` is a plain C struct, for which all zeroes is a valid value.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    // SAFETY: both pointers are valid for the duration of the call.
    let res = unsafe { libc::localtime_r(&t, &mut tm) };
    if res.is_null() { 0 } else { tm.tm_gmtoff }
}
