//! `lib/procutil`: signals. Also the process limits, which the Go runtime handles on its own.
use std::sync::LazyLock;
use std::sync::atomic::{AtomicI32, Ordering};

use crossbeam_channel::{Receiver, Sender, bounded};
use parking_lot::Mutex;

use crate::cgroup;

/// The write end of the pipe from the signal handler to the dispatcher thread.
static PIPE: AtomicI32 = AtomicI32::new(-1);
static SUBSCRIBERS: Mutex<Vec<(Vec<i32>, Sender<i32>)>> = Mutex::new(Vec::new());

extern "C" fn on_signal(signal: libc::c_int) {
    let byte = signal as u8;
    // SAFETY: write is async-signal-safe, and errno is restored for the interrupted code.
    unsafe {
        let errno = *libc::__errno_location();
        libc::write(PIPE.load(Ordering::Relaxed), (&raw const byte).cast(), 1);
        *libc::__errno_location() = errno;
    }
}

static DISPATCHER: LazyLock<()> = LazyLock::new(|| {
    let mut fds = [0; 2];
    // SAFETY: `fds` has room for the two descriptors.
    if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
        crate::panicf!("FATAL: cannot create signal pipe: {}", std::io::Error::last_os_error());
    }
    PIPE.store(fds[1], Ordering::Relaxed);
    std::thread::spawn(move || {
        let mut byte = 0u8;
        loop {
            // SAFETY: reads one byte into `byte`; the descriptor is never closed.
            if unsafe { libc::read(fds[0], (&raw mut byte).cast(), 1) } != 1 {
                continue;
            }
            let signal = i32::from(byte);
            for (signals, tx) in SUBSCRIBERS.lock().iter() {
                if signals.contains(&signal) {
                    // A full channel already has a pending signal.
                    let _ = tx.try_send(signal);
                }
            }
        }
    });
});

fn set_handler(signal: i32, handler: libc::sighandler_t) {
    // SAFETY: sigaction is a plain C struct, for which all zeroes is a valid value.
    let mut action: libc::sigaction = unsafe { std::mem::zeroed() };
    action.sa_sigaction = handler;
    action.sa_flags = libc::SA_RESTART;
    // SAFETY: `action` is initialized, and the handler is async-signal-safe.
    if unsafe { libc::sigaction(signal, &raw const action, std::ptr::null_mut()) } != 0 {
        crate::panicf!("FATAL: cannot set handler for signal {signal}: {}", std::io::Error::last_os_error());
    }
}

fn notify(signals: &[i32]) -> Receiver<i32> {
    LazyLock::force(&DISPATCHER);
    let (tx, rx) = bounded(1);
    SUBSCRIBERS.lock().push((signals.to_vec(), tx));
    for &signal in signals {
        set_handler(signal, on_signal as extern "C" fn(libc::c_int) as libc::sighandler_t);
    }
    rx
}

/// Waits for SIGTERM or SIGINT and returns it. SIGHUP doesn't terminate the program meanwhile.
///
/// A second SIGTERM or SIGINT then terminates the program.
pub fn wait_for_sigterm() -> i32 {
    let rx = notify(&[libc::SIGINT, libc::SIGTERM]);
    // SIGHUP is used for config reloading.
    let _hup = notify(&[libc::SIGHUP]);
    let signal = rx.recv().unwrap_or(libc::SIGTERM);
    set_handler(libc::SIGINT, libc::SIG_DFL);
    set_handler(libc::SIGTERM, libc::SIG_DFL);
    signal
}

/// Waits for SIGTERM or SIGINT like [`wait_for_sigterm`], but SIGHUP still terminates the program.
pub fn wait_for_interrupt() -> i32 {
    let signal = notify(&[libc::SIGINT, libc::SIGTERM]).recv().unwrap_or(libc::SIGTERM);
    set_handler(libc::SIGINT, libc::SIG_DFL);
    set_handler(libc::SIGTERM, libc::SIG_DFL);
    signal
}

/// Sends SIGHUP to the current process.
pub fn self_sighup() {
    // SAFETY: plain syscalls.
    if unsafe { libc::kill(libc::getpid(), libc::SIGHUP) } != 0 {
        crate::panicf!("FATAL: cannot send SIGHUP to itself: {}", std::io::Error::last_os_error());
    }
}

/// Returns a channel which receives a value on every SIGHUP.
pub fn new_sighup_chan() -> Receiver<i32> {
    notify(&[libc::SIGHUP])
}

/// Raises the soft limit on the number of open files to the hard one.
///
/// The Go runtime does this on startup. The usual soft limit of 1024 is too low for a server.
pub fn raise_open_files_limit() -> std::io::Result<()> {
    let mut limit = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
    // SAFETY: `limit` is a valid out pointer.
    if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    limit.rlim_cur = limit.rlim_max;
    // SAFETY: `limit` is a valid limit.
    if unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &limit) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

/// The soft limit on `resource`; `None` if there is no limit.
fn soft_limit(resource: libc::__rlimit_resource_t) -> Option<u64> {
    let mut limit = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
    // SAFETY: `limit` is a valid out pointer.
    let is_known = unsafe { libc::getrlimit(resource, &mut limit) } == 0;
    (is_known && limit.rlim_cur != libc::RLIM_INFINITY).then_some(limit.rlim_cur)
}

fn to_usize(limit: Option<u64>) -> usize {
    limit.and_then(|n| usize::try_from(n).ok()).unwrap_or(usize::MAX)
}

/// The maximum number of file descriptors the process may open.
pub fn open_files_limit() -> usize {
    to_usize(soft_limit(libc::RLIMIT_NOFILE))
}

/// The maximum number of threads the process may have, if it was alone on the host.
pub fn threads_limit() -> usize {
    let sysctl = |path: &str| std::fs::read_to_string(path).ok()?.trim().parse::<u64>().ok();
    let limits = [
        soft_limit(libc::RLIMIT_NPROC),
        cgroup::get_pids_limit(),
        sysctl("/proc/sys/kernel/threads-max"),
        sysctl("/proc/sys/kernel/pid_max"),
        // The stack of a thread and its guard page are separate mappings. The other half is for mapped files.
        sysctl("/proc/sys/vm/max_map_count").map(|n| n / 4),
    ];
    to_usize(limits.into_iter().flatten().min())
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    #[test]
    fn receives_sighup() {
        let rx = super::new_sighup_chan();
        super::self_sighup();
        assert_eq!(rx.recv_timeout(Duration::from_secs(10)), Ok(libc::SIGHUP));
    }
}
