//! Stopping child processes gracefully.
use std::process::{Child, Command};

/// Lets [`interrupt`] reach the process which `command` starts.
#[cfg(unix)]
pub fn interruptible(command: &mut Command) -> &mut Command {
    command
}

/// Lets [`interrupt`] reach the process which `command` starts.
#[cfg(windows)]
pub fn interruptible(command: &mut Command) -> &mut Command {
    use windows_sys::Win32::System::Console::AllocConsole;
    use windows_sys::Win32::System::Threading::CREATE_NEW_PROCESS_GROUP;

    // Console events reach only the processes at the same console. Fails if there is one already.
    // SAFETY: the call has no preconditions.
    unsafe { AllocConsole() };
    // The event must not reach the test itself.
    std::os::windows::process::CommandExt::creation_flags(command, CREATE_NEW_PROCESS_GROUP)
}

/// Sends SIGINT.
#[cfg(unix)]
pub fn interrupt(child: &Child) {
    signal(child, libc::SIGINT);
}

/// Sends `signal`.
#[cfg(unix)]
pub fn signal(child: &Child, signal: i32) {
    let pid = libc::pid_t::try_from(child.id()).unwrap();
    // SAFETY: a plain syscall. The process is a child which hasn't been waited for, so the pid is valid.
    assert_eq!(unsafe { libc::kill(pid, signal) }, 0);
}

/// Sends Ctrl+Break, which the programs treat like Ctrl+C.
#[cfg(windows)]
pub fn interrupt(child: &Child) {
    use windows_sys::Win32::System::Console::{CTRL_BREAK_EVENT, GenerateConsoleCtrlEvent};

    // SAFETY: a plain call. The process is a child which leads its own group.
    let ok = unsafe { GenerateConsoleCtrlEvent(CTRL_BREAK_EVENT, child.id()) };
    assert_ne!(ok, 0, "cannot send Ctrl+Break: {}", std::io::Error::last_os_error());
}
