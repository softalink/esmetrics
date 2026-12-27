//! `app/vmctl/terminal`, and the terminal settings which the progress bars need.
use std::fs::File;
use std::os::fd::AsRawFd;
use std::sync::LazyLock;

use anyhow::{Context, Result};
use parking_lot::Mutex;

/// Returns true if the file descriptor is terminal.
fn is_terminal(fd: i32) -> bool {
    // SAFETY: `isatty` accepts any descriptor.
    unsafe { libc::isatty(fd) == 1 }
}

pub fn is_stdout_terminal() -> bool {
    is_terminal(libc::STDOUT_FILENO)
}

/// The controlling terminal; stdin if there is none.
fn tty() -> i32 {
    static TTY: LazyLock<Option<File>> = LazyLock::new(|| File::open("/dev/tty").ok());
    TTY.as_ref().map_or(libc::STDIN_FILENO, AsRawFd::as_raw_fd)
}

/// The rows and the columns of the terminal.
pub fn terminal_size() -> Option<(usize, usize)> {
    let mut size = libc::winsize { ws_row: 0, ws_col: 0, ws_xpixel: 0, ws_ypixel: 0 };
    // SAFETY: `size` is a valid out pointer.
    let is_known = unsafe { libc::ioctl(tty(), libc::TIOCGWINSZ, &raw mut size) } == 0;
    is_known.then(|| (usize::from(size.ws_row), usize::from(size.ws_col)))
}

/// The settings before the echo was disabled.
static OLD_SETTINGS: Mutex<Option<libc::termios>> = Mutex::new(None);

/// Stops the terminal from showing the input, which would break the progress bars.
pub fn disable_echo() -> Result<()> {
    let mut old = OLD_SETTINGS.lock();
    // SAFETY: an all-zero `termios` is valid.
    let mut settings: libc::termios = unsafe { std::mem::zeroed() };
    // SAFETY: `settings` is a valid out pointer.
    if unsafe { libc::tcgetattr(tty(), &raw mut settings) } != 0 {
        return Err(std::io::Error::last_os_error())
            .context("error when puts the terminal connected to the given file descriptor");
    }
    *old = Some(settings);
    settings.c_lflag &= !libc::ECHO;
    settings.c_lflag |= libc::ICANON | libc::ISIG;
    settings.c_iflag |= libc::ICRNL;
    // SAFETY: `settings` is initialized.
    if unsafe { libc::tcsetattr(tty(), libc::TCSANOW, &raw const settings) } != 0 {
        return Err(std::io::Error::last_os_error()).context("error update terminal settings");
    }
    Ok(())
}

/// Reverts [`disable_echo`].
pub fn restore_echo() {
    if let Some(settings) = OLD_SETTINGS.lock().take() {
        // SAFETY: the settings were read from the terminal.
        unsafe { libc::tcsetattr(tty(), libc::TCSANOW, &raw const settings) };
    }
}
