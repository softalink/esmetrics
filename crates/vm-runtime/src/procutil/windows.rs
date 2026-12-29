use std::sync::LazyLock;

use crossbeam_channel::{Receiver, Sender, bounded};
use parking_lot::Mutex;
use windows_sys::Win32::System::Console::{CTRL_BREAK_EVENT, CTRL_C_EVENT, SetConsoleCtrlHandler};

use super::{SIGHUP, SIGINT, SIGTERM};
use crate::os;

static SUBSCRIBERS: Mutex<Vec<(Vec<i32>, Sender<i32>)>> = Mutex::new(Vec::new());

/// Passes `signal` to its subscribers, and returns whether there are any.
fn dispatch(signal: i32) -> bool {
    let mut found = false;
    for (_, tx) in SUBSCRIBERS.lock().iter().filter(|(signals, _)| signals.contains(&signal)) {
        found = true;
        // A full channel already has a pending signal.
        let _ = tx.try_send(signal);
    }
    found
}

/// Gets the console events like the Go runtime. The system calls this on a thread of its own.
unsafe extern "system" fn on_console_event(event: u32) -> i32 {
    match event {
        CTRL_C_EVENT | CTRL_BREAK_EVENT => i32::from(dispatch(SIGINT)),
        // Closing the console, logging off and shutting down.
        _ => {
            if !dispatch(SIGTERM) {
                return 0;
            }
            // The system ends the process when this returns, or after a timeout. So leave the time for a graceful stop.
            loop {
                std::thread::park();
            }
        }
    }
}

static HANDLER: LazyLock<()> = LazyLock::new(|| {
    // SAFETY: the handler may be called on any thread at any time.
    if unsafe { SetConsoleCtrlHandler(Some(on_console_event), 1) } == 0 {
        crate::panicf!("FATAL: cannot set the handler of console events: {}", std::io::Error::last_os_error());
    }
});

fn notify(signals: &[i32]) -> Receiver<i32> {
    let (tx, rx) = bounded(1);
    SUBSCRIBERS.lock().push((signals.to_vec(), tx));
    LazyLock::force(&HANDLER);
    rx
}

/// Waits for Ctrl+C, Ctrl+Break or the end of the session, and returns the signal which stands for it. Later ones are
/// ignored, as in Go.
pub fn wait_for_sigterm() -> i32 {
    notify(&[SIGINT, SIGTERM]).recv().unwrap_or(SIGTERM)
}

/// The same as [`wait_for_sigterm`]: there is no SIGHUP which could terminate the program.
pub fn wait_for_interrupt() -> i32 {
    wait_for_sigterm()
}

/// Notifies the channels of [`new_sighup_chan`]. Windows has no such signal.
pub fn self_sighup() {
    dispatch(SIGHUP);
}

/// Returns a channel which receives a value on every [`self_sighup`].
pub fn new_sighup_chan() -> Receiver<i32> {
    notify(&[SIGHUP])
}

/// Does nothing: the number of handles has no lower limit which could be raised.
pub fn raise_open_files_limit() -> std::io::Result<()> {
    Ok(())
}

/// How many handles a process may have, see
/// <https://learn.microsoft.com/en-us/archive/blogs/markrussinovich/pushing-the-limits-of-windows-handles>.
pub(crate) const MAX_HANDLES: u64 = 16_777_216;

/// The maximum number of files and sockets the process may open.
pub fn open_files_limit() -> usize {
    MAX_HANDLES as usize
}

/// The number of threads for which the memory suffices: the system has no limit of its own.
pub fn threads_limit() -> usize {
    /// The stacks of a thread in the kernel and in the program, with some space for the data of a connection.
    const THREAD_MEMORY: u64 = 128 * 1024;
    os::total_memory().map_or(usize::MAX, |n| (n / THREAD_MEMORY) as usize)
}
