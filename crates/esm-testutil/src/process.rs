//! Stopping child processes gracefully, and what the system knows about the process of the test.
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

/// The names of the threads of this process.
#[cfg(unix)]
pub fn thread_names() -> Vec<String> {
    let name = |t: std::fs::DirEntry| std::fs::read_to_string(t.path().join("comm")).unwrap_or_default();
    std::fs::read_dir("/proc/self/task")
        .unwrap()
        .filter_map(Result::ok)
        .map(|t| name(t).trim_end().to_owned())
        .collect()
}

/// The names of the threads of this process.
#[cfg(windows)]
pub fn thread_names() -> Vec<String> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE, LocalFree};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
    };
    use windows_sys::Win32::System::Threading::{GetThreadDescription, OpenThread, THREAD_QUERY_LIMITED_INFORMATION};

    let name = |id: u32| {
        // SAFETY: the handle is closed below. The description is a NUL-terminated string which must be freed.
        unsafe {
            let thread = OpenThread(THREAD_QUERY_LIMITED_INFORMATION, 0, id);
            let mut description = std::ptr::null_mut();
            let mut name = String::new();
            if !thread.is_null() && GetThreadDescription(thread, &raw mut description) >= 0 {
                let len = (0..).take_while(|&i| *description.add(i) != 0).count();
                name = String::from_utf16_lossy(std::slice::from_raw_parts(description, len));
                LocalFree(description.cast());
            }
            CloseHandle(thread);
            name
        }
    };
    let mut names = Vec::new();
    // SAFETY: `entry` has its size set, as the calls need it, and the snapshot is closed at the end.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
        assert_ne!(snapshot, INVALID_HANDLE_VALUE);
        let mut entry: THREADENTRY32 = std::mem::zeroed();
        entry.dwSize = size_of::<THREADENTRY32>() as u32;
        let mut ok = Thread32First(snapshot, &raw mut entry);
        while ok != 0 {
            if entry.th32OwnerProcessID == std::process::id() {
                names.push(name(entry.th32ThreadID));
            }
            ok = Thread32Next(snapshot, &raw mut entry);
        }
        CloseHandle(snapshot);
    }
    names
}

/// The physical memory which this process uses, in bytes.
#[cfg(unix)]
pub fn resident_memory() -> usize {
    let statm = std::fs::read_to_string("/proc/self/statm").unwrap();
    statm.split_whitespace().nth(1).unwrap().parse::<usize>().unwrap() * 4096
}

/// The physical memory which this process uses, in bytes.
#[cfg(windows)]
pub fn resident_memory() -> usize {
    use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    // SAFETY: PROCESS_MEMORY_COUNTERS is a plain C struct, and the call gets its size.
    unsafe {
        let mut counters: PROCESS_MEMORY_COUNTERS = std::mem::zeroed();
        let size = size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        assert_ne!(K32GetProcessMemoryInfo(GetCurrentProcess(), &raw mut counters, size), 0);
        counters.WorkingSetSize
    }
}
