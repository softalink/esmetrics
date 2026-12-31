//! The standard `log` package of Go, which most of the messages of vmctl go through.
use std::fmt::Arguments;
use std::io::Write as _;

use crate::gotime::Time;

/// `log.Print`: writes the message with a timestamp to stderr.
pub fn print(args: Arguments<'_>) {
    let mut line = format!("{} {args}", Time::log_prefix());
    if !line.ends_with('\n') {
        line.push('\n');
    }
    write(&line);
}

/// Writes `s` to stderr as it is, like `log.Writer().Write`.
pub fn write(s: &str) {
    // There is nowhere to report a failure to.
    let _ = std::io::stderr().lock().write_all(s.as_bytes());
}

/// `log.Printf`
#[macro_export]
macro_rules! logf {
    ($($a:tt)*) => { $crate::stdlog::print(format_args!($($a)*)) };
}

/// Prints to stdout like `fmt.Println`. Unlike `println!`, it ignores a closed pipe.
pub fn println(s: &str) {
    let _ = writeln!(std::io::stdout().lock(), "{s}");
}

/// Prints to stdout like `fmt.Print`.
pub fn print_stdout(s: &str) {
    let mut out = std::io::stdout().lock();
    let _ = out.write_all(s.as_bytes()).and_then(|()| out.flush());
}
