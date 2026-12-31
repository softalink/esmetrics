//! `lib/logger`: Go-compatible log lines.
use std::collections::HashMap;
use std::fmt::{Arguments, Write as _};
use std::io::Write;
use std::panic::Location;

use parking_lot::{Mutex, RwLock};

mod config;
mod throttler;

pub use config::{init, init_no_log_flags};
pub use throttler::{LogThrottler, with_throttler};

/// Log severity, in increasing order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Info,
    Warn,
    Error,
    Fatal,
    Panic,
}

impl Level {
    fn as_str(self) -> &'static str {
        match self {
            Self::Info => "info",
            Self::Warn => "warn",
            Self::Error => "error",
            Self::Fatal => "fatal",
            Self::Panic => "panic",
        }
    }
}

/// The settings of the logger. [`init`] fills them from the flags, which logging itself never reads.
struct Config {
    min_level: Level,
    json: bool,
    /// Names of the `ts`, `level`, `caller` and `msg` JSON fields; empty for the default name.
    fields: [String; 4],
    timestamps: bool,
    /// Whether timestamps are in the process time zone rather than in UTC.
    local_time: bool,
    max_arg_len: usize,
    errors_per_second: u64,
    warns_per_second: u64,
}

impl Config {
    const DEFAULT: Config = Config {
        min_level: Level::Info,
        json: false,
        fields: [String::new(), String::new(), String::new(), String::new()],
        timestamps: true,
        local_time: false,
        max_arg_len: 5000,
        errors_per_second: 0,
        warns_per_second: 0,
    };
}

static CONFIG: RwLock<Config> = RwLock::new(Config::DEFAULT);

/// Where lines go; stderr if `None`.
static OUTPUT: Mutex<Option<Box<dyn Write + Send>>> = Mutex::new(None);

/// Redirects the log, for tests.
pub fn set_output_for_tests(w: Box<dyn Write + Send>) {
    *OUTPUT.lock() = Some(w);
}

/// Restores logging to stderr.
pub fn reset_output_for_tests() {
    *OUTPUT.lock() = None;
}

/// Writes one log line: `<timestamp>\t<level>\t<file>:<line>\t<message>`.
/// `format` is the format string of `args`: its text is never shortened by `-loggerMaxArgLen`.
///
/// Exits for [`Level::Panic`] with JSON output; otherwise the caller panics or exits.
pub fn log(level: Level, file: &str, line: u32, format: &str, args: Arguments<'_>) {
    let mut location = format!("{file}:{line}");
    if cfg!(windows) {
        // The compiler writes the paths of the host. The logs are the same everywhere, as in Go.
        location = location.replace('\\', "/");
    }
    let cfg = CONFIG.read();
    if level < cfg.min_level {
        // Suppressed messages are still counted.
        count_message(level, &location, false);
        return;
    }
    let msg = format_log_message(cfg.max_arg_len, format, args);
    let printed = write_message(&cfg, level, &msg, &location);
    count_message(level, &location, printed);
    if level == Level::Panic && cfg.json {
        // Do not clutter JSON output with a panic stack trace.
        std::process::exit(255);
    }
}

fn count_message(level: Level, location: &str, printed: bool) {
    let name = format!(
        "vm_log_messages_total{{app_version={}, level={}, location={}, is_printed=\"{printed}\"}}",
        crate::gofmt::quote(crate::buildinfo::metrics_version()),
        crate::gofmt::quote(level.as_str()),
        crate::gofmt::quote(location),
    );
    crate::metrics::get_or_create_counter(&name).inc();
}

/// `logger.WarnfSkipframes`. Instead of counting frames, the location is the caller's, or with a
/// chain of `#[track_caller]` functions the caller of the outermost one. `format` is the format
/// string of `args`.
#[track_caller]
pub fn warnf_skipframes(format: &str, args: Arguments<'_>) {
    log_at_caller(Level::Warn, format, args);
}

/// `logger.ErrorfSkipframes`, see [`warnf_skipframes`].
#[track_caller]
pub fn errorf_skipframes(format: &str, args: Arguments<'_>) {
    log_at_caller(Level::Error, format, args);
}

#[track_caller]
fn log_at_caller(level: Level, format: &str, args: Arguments<'_>) {
    let at = Location::caller();
    log(level, at.file(), at.line(), format, args);
}

/// The logger handed to code which takes a ready message, such as the HTTP server.
pub struct StdErrorLogger;

/// `logger.StdErrorLogger()`.
pub fn std_error_logger() -> StdErrorLogger {
    StdErrorLogger
}

impl StdErrorLogger {
    /// Logs `message` as an error, with the location of the caller.
    #[track_caller]
    pub fn print(&self, message: &str) {
        errorf_skipframes("{}", format_args!("{message}"));
    }
}

/// `LimitStringLen`: the head and the tail of a string which is too long.
fn limit_string_len(s: &str, max_len: usize) -> Option<(&str, &str)> {
    let max_len = max_len.max(4);
    if s.len() <= max_len {
        return None;
    }
    let n = max_len / 2 - 1;
    Some((&s[..s.floor_char_boundary(n)], &s[s.ceil_char_boundary(s.len() - n)..]))
}

/// Formats the message, shortening long arguments.
///
/// `format_args!` hides the arguments, but a string argument arrives in a single write, so
/// writes longer than `max_arg_len` are shortened. Writes which are a part of the text of
/// `format` are constant, so they are kept.
fn format_log_message(max_arg_len: usize, format: &str, args: Arguments<'_>) -> String {
    struct Limiter<'a> {
        out: String,
        max: usize,
        format: &'a str,
    }
    impl Limiter<'_> {
        fn is_constant(&self, s: &str) -> bool {
            self.format.contains(s) || self.format.replace("{{", "{").replace("}}", "}").contains(s)
        }
    }
    impl std::fmt::Write for Limiter<'_> {
        fn write_str(&mut self, s: &str) -> std::fmt::Result {
            match limit_string_len(s, self.max) {
                Some((head, tail)) if !self.is_constant(s) => {
                    self.out.push_str(head);
                    self.out.push_str("..");
                    self.out.push_str(tail);
                }
                _ => self.out.push_str(s),
            }
            Ok(())
        }
    }
    if let Some(s) = args.as_str() {
        return s.to_owned();
    }
    let mut w = Limiter { out: String::new(), max: max_arg_len, format };
    // Only a broken Display impl fails; keep what it has written.
    let _ = w.write_fmt(args);
    w.out
}

/// Allows at most `limit` messages per location and second.
#[derive(Default)]
struct LogLimit {
    window: u64,
    counts: HashMap<String, u64>,
}

impl LogLimit {
    /// Returns `None` to suppress the message, else the prefix to add to it.
    fn check(&mut self, location: &str, limit: u64) -> Option<String> {
        if limit == 0 {
            return Some(String::new());
        }
        let now = crate::clock::now_secs();
        if now != self.window {
            self.window = now;
            self.counts.clear();
        }
        let n = self.counts.entry(location.to_owned()).or_insert(0);
        let seen = *n;
        if seen > limit {
            return None;
        }
        *n += 1;
        // Report the suppression only once.
        Some(if seen == limit { format!("suppressing log message with rate limit={limit}: ") } else { String::new() })
    }
}

static LIMIT: std::sync::LazyLock<Mutex<LogLimit>> = std::sync::LazyLock::new(Default::default);

fn write_message(cfg: &Config, level: Level, msg: &str, location: &str) -> bool {
    let limit = match level {
        Level::Error => cfg.errors_per_second,
        Level::Warn => cfg.warns_per_second,
        _ => 0,
    };
    let Some(prefix) = LIMIT.lock().check(location, limit) else { return false };
    let msg = format!("{prefix}{msg}");
    let msg = msg.trim_end_matches('\n');
    let line = format_line(cfg, level, msg, location, crate::clock::now_millis());
    let mut output = OUTPUT.lock();
    // A failed write has nowhere to be reported.
    let _ = match output.as_mut() {
        Some(w) => w.write_all(line.as_bytes()),
        None => std::io::stderr().lock().write_all(line.as_bytes()),
    };
    true
}

fn format_line(cfg: &Config, level: Level, msg: &str, location: &str, now_millis: i64) -> String {
    use crate::gofmt::quote;
    let timestamp = cfg.timestamps.then(|| config::format_timestamp(now_millis, cfg.local_time));
    let level = level.as_str();
    if !cfg.json {
        return match timestamp {
            Some(ts) => format!("{ts}\t{level}\t{location}\t{msg}\n"),
            None => format!("{level}\t{location}\t{msg}\n"),
        };
    }
    let field = |i: usize| {
        let name = &cfg.fields[i];
        quote(if name.is_empty() { ["ts", "level", "caller", "msg"][i] } else { name })
    };
    let ts = timestamp.map(|ts| format!("{}:{},", field(0), quote(&ts))).unwrap_or_default();
    format!("{{{ts}{}:{},{}:{},{}:{}}}\n", field(1), quote(level), field(2), quote(location), field(3), quote(msg))
}

/// Formats Unix milliseconds as `2006-01-02T15:04:05.000Z`.
pub fn format_utc_millis(ts: i64) -> String {
    let (secs, ms) = (ts.div_euclid(1000), ts.rem_euclid(1000));
    let (days, sod) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Civil-from-days algorithm by Howard Hinnant.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{ms:03}Z", sod / 3600, sod / 60 % 60, sod % 60)
}

/// `logger.Infof`
#[macro_export]
macro_rules! infof {
    ($fmt:expr $(, $($a:tt)*)?) => {
        $crate::logger::log($crate::logger::Level::Info, file!(), line!(), $fmt, format_args!($fmt $(, $($a)*)?))
    };
}
/// `logger.Warnf`
#[macro_export]
macro_rules! warnf {
    ($fmt:expr $(, $($a:tt)*)?) => {
        $crate::logger::log($crate::logger::Level::Warn, file!(), line!(), $fmt, format_args!($fmt $(, $($a)*)?))
    };
}
/// `logger.Errorf`
#[macro_export]
macro_rules! errorf {
    ($fmt:expr $(, $($a:tt)*)?) => {
        $crate::logger::log($crate::logger::Level::Error, file!(), line!(), $fmt, format_args!($fmt $(, $($a)*)?))
    };
}
/// `logger.Fatalf`: logs and exits with a non-zero code.
#[macro_export]
macro_rules! fatalf {
    ($fmt:expr $(, $($a:tt)*)?) => {{
        $crate::logger::log($crate::logger::Level::Fatal, file!(), line!(), $fmt, format_args!($fmt $(, $($a)*)?));
        std::process::exit(255)
    }};
}
/// `logger.Panicf`: logs and panics. For broken invariants only.
#[macro_export]
macro_rules! panicf {
    ($fmt:expr $(, $($a:tt)*)?) => {{
        $crate::logger::log($crate::logger::Level::Panic, file!(), line!(), $fmt, format_args!($fmt $(, $($a)*)?));
        panic!($fmt $(, $($a)*)?)
    }};
}
/// `LogThrottler.Errorf`
#[macro_export]
macro_rules! throttled_errorf {
    ($throttler:expr, $fmt:expr $(, $($a:tt)*)?) => {
        $throttler.errorf($fmt, format_args!($fmt $(, $($a)*)?))
    };
}
/// `LogThrottler.Warnf`
#[macro_export]
macro_rules! throttled_warnf {
    ($throttler:expr, $fmt:expr $(, $($a:tt)*)?) => {
        $throttler.warnf($fmt, format_args!($fmt $(, $($a)*)?))
    };
}

#[cfg(test)]
mod tests;
