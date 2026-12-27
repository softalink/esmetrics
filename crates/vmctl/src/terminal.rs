//! `app/vmctl/terminal`

/// Returns true if the file descriptor is terminal.
pub fn is_terminal(fd: i32) -> bool {
    // SAFETY: `isatty` accepts any descriptor.
    unsafe { libc::isatty(fd) == 1 }
}

pub fn is_stdout_terminal() -> bool {
    is_terminal(libc::STDOUT_FILENO)
}
