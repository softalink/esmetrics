//! `app/vmctl/terminal`, and the terminal settings which the progress bars need.
#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

#[cfg(unix)]
pub use unix::{disable_echo, restore_echo, terminal_size};
#[cfg(windows)]
pub use windows::{disable_echo, restore_echo, terminal_size};

/// Whether the output goes to a terminal. Go always says yes on Windows, which breaks prompts and redirected output.
pub fn is_stdout_terminal() -> bool {
    std::io::IsTerminal::is_terminal(&std::io::stdout())
}
