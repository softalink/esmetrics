use std::io;

use anyhow::{Context, Result};
use parking_lot::Mutex;
use windows_sys::Win32::System::Console::{
    CONSOLE_SCREEN_BUFFER_INFO, ENABLE_ECHO_INPUT, ENABLE_VIRTUAL_TERMINAL_PROCESSING, GetConsoleMode,
    GetConsoleScreenBufferInfo, GetStdHandle, STD_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, SetConsoleMode,
};

/// The rows and the columns of the terminal.
pub fn terminal_size() -> Option<(usize, usize)> {
    // SAFETY: CONSOLE_SCREEN_BUFFER_INFO is a plain C struct, for which all zeroes is a valid value.
    let mut info: CONSOLE_SCREEN_BUFFER_INFO = unsafe { std::mem::zeroed() };
    // SAFETY: `info` is a valid out pointer. The call fails for handles which aren't consoles.
    if unsafe { GetConsoleScreenBufferInfo(GetStdHandle(STD_OUTPUT_HANDLE), &raw mut info) } == 0 {
        return None;
    }
    let size = |first: i16, last: i16| usize::try_from(i32::from(last) - i32::from(first) + 1).ok();
    Some((size(info.srWindow.Top, info.srWindow.Bottom)?, size(info.srWindow.Left, info.srWindow.Right)?))
}

/// Changes the mode of a console, and returns the previous one.
fn change_mode(handle: STD_HANDLE, change: impl FnOnce(u32) -> u32) -> io::Result<u32> {
    let mut mode = 0;
    // SAFETY: `mode` is a valid out pointer. The calls fail for handles which aren't consoles.
    let ok = unsafe {
        let handle = GetStdHandle(handle);
        GetConsoleMode(handle, &raw mut mode) != 0 && SetConsoleMode(handle, change(mode)) != 0
    };
    if ok { Ok(mode) } else { Err(io::Error::last_os_error()) }
}

/// The modes of the input and the output before the echo was disabled.
static OLD_MODES: Mutex<Option<(u32, u32)>> = Mutex::new(None);

/// Stops the terminal from showing the input, which would break the progress bars, and lets it understand their escape sequences.
pub fn disable_echo() -> Result<()> {
    let mut old = OLD_MODES.lock();
    let input = change_mode(STD_INPUT_HANDLE, |mode| mode & !ENABLE_ECHO_INPUT)
        .context("error when puts the terminal connected to the given file descriptor")?;
    let output = change_mode(STD_OUTPUT_HANDLE, |mode| mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING)
        .context("error update terminal settings");
    if output.is_err() {
        let _ = change_mode(STD_INPUT_HANDLE, |_| input);
    }
    *old = Some((input, output?));
    Ok(())
}

/// Reverts [`disable_echo`].
pub fn restore_echo() {
    if let Some((input, output)) = OLD_MODES.lock().take() {
        let _ = change_mode(STD_INPUT_HANDLE, |_| input);
        let _ = change_mode(STD_OUTPUT_HANDLE, |_| output);
    }
}
