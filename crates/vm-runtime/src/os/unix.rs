use std::ffi::CStr;
use std::fs::OpenOptions;
use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::os::fd::{AsRawFd, BorrowedFd};
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::net::UnixStream;
use std::time::Duration;

pub use libc::{POLLERR, POLLHUP, POLLIN, POLLOUT, pollfd as PollFd};
pub use std::os::fd::RawFd;

use super::LocalZone;

/// A descriptor which [`poll`] skips.
pub const NO_FD: RawFd = -1;

/// The events to poll for in order to see that the peer closes the connection.
pub const HANGUP_EVENTS: i16 = libc::POLLRDHUP;

/// Waits until something happens on one of `fds` and returns the number of these. `None` waits forever.
pub fn poll(fds: &mut [PollFd], timeout: Option<Duration>) -> io::Result<usize> {
    let millis = timeout.map_or(-1, |t| i32::try_from(t.as_millis()).unwrap_or(i32::MAX));
    // SAFETY: the pointer and length describe `fds`.
    let n = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, millis) };
    usize::try_from(n).map_err(|_| io::Error::last_os_error())
}

/// Shuts down both directions of a socket owned elsewhere, waking any thread blocked on it.
pub fn shutdown_fd(fd: RawFd) {
    // SAFETY: shutdown only takes the descriptor number; the caller keeps the socket open.
    unsafe { libc::shutdown(fd, libc::SHUT_RDWR) };
}

/// Shuts down the sending side of a socket owned elsewhere.
pub fn shutdown_write(fd: RawFd) {
    // SAFETY: shutdown only takes the descriptor number; the caller keeps the socket open.
    unsafe { libc::shutdown(fd, libc::SHUT_WR) };
}

fn set_option(conn: &TcpStream, level: libc::c_int, option: libc::c_int, value: libc::c_int) -> io::Result<()> {
    // SAFETY: the value pointer and length describe a live c_int, and the descriptor is open.
    let result = unsafe {
        libc::setsockopt(
            conn.as_raw_fd(),
            level,
            option,
            (&raw const value).cast(),
            size_of::<libc::c_int>() as libc::socklen_t,
        )
    };
    if result == 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
}

/// Enables TCP keep-alive probes every `period`. Failures only disable them.
pub fn set_keepalive(conn: &TcpStream, period: Duration) {
    let secs = libc::c_int::try_from(period.as_secs()).unwrap_or(libc::c_int::MAX);
    let _ = set_option(conn, libc::SOL_SOCKET, libc::SO_KEEPALIVE, 1);
    let _ = set_option(conn, libc::IPPROTO_TCP, libc::TCP_KEEPIDLE, secs);
    let _ = set_option(conn, libc::IPPROTO_TCP, libc::TCP_KEEPINTVL, secs);
}

/// Limits the time which sent data may stay unacknowledged.
pub fn set_user_timeout(conn: &TcpStream, timeout: Duration) -> io::Result<()> {
    let millis = libc::c_int::try_from(timeout.as_millis()).unwrap_or(libc::c_int::MAX);
    set_option(conn, libc::IPPROTO_TCP, libc::TCP_USER_TIMEOUT, millis)
}

/// The local time zone at the given Unix time; `None` if the year is out of range.
pub fn local_zone(unix_secs: i64) -> Option<LocalZone> {
    // SAFETY: an all-zero `tm` is a valid value of this plain C struct, whose only pointer may be null.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    // SAFETY: both pointers are valid for the duration of the call.
    if unsafe { libc::localtime_r(&raw const unix_secs, &raw mut tm) }.is_null() {
        return None;
    }
    let name = if tm.tm_zone.is_null() {
        String::new()
    } else {
        // SAFETY: a non-null `tm_zone` set by `localtime_r` is a NUL-terminated string.
        unsafe { CStr::from_ptr(tm.tm_zone) }.to_string_lossy().into_owned()
    };
    Some(LocalZone { offset: tm.tm_gmtoff, name, is_dst: tm.tm_isdst > 0 })
}

/// Seconds since the Unix epoch from the kernel's tick, which may be some milliseconds late.
pub(crate) fn coarse_unix_secs() -> Option<u64> {
    let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: `ts` is valid for the write.
    let ok = unsafe { libc::clock_gettime(libc::CLOCK_REALTIME_COARSE, &raw mut ts) } == 0;
    ok.then(|| u64::try_from(ts.tv_sec).unwrap_or_default())
}

/// The size of the physical memory in bytes.
pub(crate) fn total_memory() -> io::Result<u64> {
    // SAFETY: sysinfo is a plain C struct, for which all zeroes is a valid value.
    let mut si: libc::sysinfo = unsafe { std::mem::zeroed() };
    // SAFETY: `si` is a valid out pointer.
    if unsafe { libc::sysinfo(&raw mut si) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(u64::from(si.mem_unit).saturating_mul(si.totalram))
}

/// The number of CPUs in the affinity mask of the process.
pub(crate) fn num_cpu() -> usize {
    // SAFETY: cpu_set_t is a plain bit mask, for which all zeroes is a valid value.
    let mut set: libc::cpu_set_t = unsafe { std::mem::zeroed() };
    // SAFETY: the size passed matches the buffer.
    let ok = unsafe { libc::sched_getaffinity(0, size_of::<libc::cpu_set_t>(), &raw mut set) } == 0;
    // SAFETY: the set was filled by the kernel.
    let n = if ok { unsafe { libc::CPU_COUNT(&set) } } else { 0 };
    usize::try_from(n).unwrap_or(0).max(1)
}

/// The size of a memory page in bytes.
pub fn page_size() -> u64 {
    // SAFETY: sysconf has no preconditions.
    u64::try_from(unsafe { libc::sysconf(libc::_SC_PAGESIZE) }).unwrap_or(4096)
}

/// Fills `buf` with random bytes which nobody can guess.
pub fn fill_random(buf: &mut [u8]) -> io::Result<()> {
    let mut filled = 0;
    while filled < buf.len() {
        // SAFETY: the pointer and length describe the unfilled tail of `buf`.
        let n = unsafe { libc::getrandom(buf[filled..].as_mut_ptr().cast(), buf.len() - filled, 0) };
        match usize::try_from(n) {
            Ok(n) => filled += n,
            Err(_) => {
                let err = io::Error::last_os_error();
                if err.kind() != io::ErrorKind::Interrupted {
                    return Err(err);
                }
            }
        }
    }
    Ok(())
}

/// The name of the host.
pub fn hostname() -> io::Result<String> {
    std::fs::read_to_string("/proc/sys/kernel/hostname").map(|s| s.trim_end().to_owned())
}

/// The name and the release of the system.
pub(crate) fn name_and_release() -> (&'static str, io::Result<String>) {
    ("linux", std::fs::read_to_string("/proc/sys/kernel/osrelease").map(|s| s.trim_end().to_owned()))
}

/// Sets the permissions of the files which `options` create.
pub fn set_mode(options: &mut OpenOptions, mode: u32) -> &mut OpenOptions {
    options.mode(mode)
}

/// Wakes the thread blocked in accepting connections at a listener owned elsewhere. No connection is accepted afterwards.
pub fn shutdown_listener(fd: RawFd) {
    shutdown_fd(fd);
}

/// Returns another descriptor of an open TCP connection owned elsewhere.
///
/// # Safety
///
/// `fd` must stay open during the call.
pub unsafe fn dup_tcp(fd: RawFd) -> io::Result<TcpStream> {
    // SAFETY: guaranteed by the caller.
    let fd = unsafe { BorrowedFd::borrow_raw(fd) };
    Ok(TcpStream::from(fd.try_clone_to_owned()?))
}

/// Interrupts a [`poll`] of another thread.
pub struct Waker {
    rx: UnixStream,
    tx: UnixStream,
}

impl Waker {
    pub fn new() -> io::Result<Self> {
        let (rx, tx) = UnixStream::pair()?;
        Ok(Self { rx, tx })
    }

    /// Makes [`fd`](Self::fd) readable until [`clear`](Self::clear). Must not be called twice before that.
    pub fn wake(&self) {
        // A single byte always fits into the empty buffer of the pair.
        let _ = (&self.tx).write(&[0]);
    }

    /// Undoes one [`wake`](Self::wake).
    pub fn clear(&self) {
        let _ = (&self.rx).read(&mut [0]);
    }

    /// The descriptor to poll for [`POLLIN`].
    pub fn fd(&self) -> RawFd {
        self.rx.as_raw_fd()
    }
}

/// The descriptor of `conn`, for the functions here.
pub fn tcp_fd(conn: &TcpStream) -> RawFd {
    conn.as_raw_fd()
}

/// The environment variable with the home directory of the user.
pub const HOME_VAR: &str = "HOME";
