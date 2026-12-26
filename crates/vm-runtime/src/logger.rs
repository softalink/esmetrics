//! `lib/logger`: Go-compatible log lines on stderr.
use std::fmt::Arguments;
use std::io::Write;

/// Log severity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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

/// Writes one log line: `<timestamp>\t<level>\t<file>:<line>\t<message>`.
pub fn log(level: Level, file: &str, line: u32, args: Arguments<'_>) {
    let ts = crate::clock::now_millis();
    let out = format!("{}\t{}\t{file}:{line}\t{args}\n", format_utc_millis(ts), level.as_str());
    // A failed write to stderr has nowhere to be reported.
    let _ = std::io::stderr().lock().write_all(out.as_bytes());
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
macro_rules! infof { ($($a:tt)*) => { $crate::logger::log($crate::logger::Level::Info, file!(), line!(), format_args!($($a)*)) } }
/// `logger.Warnf`
#[macro_export]
macro_rules! warnf { ($($a:tt)*) => { $crate::logger::log($crate::logger::Level::Warn, file!(), line!(), format_args!($($a)*)) } }
/// `logger.Errorf`
#[macro_export]
macro_rules! errorf { ($($a:tt)*) => { $crate::logger::log($crate::logger::Level::Error, file!(), line!(), format_args!($($a)*)) } }
/// `logger.Fatalf`: logs and exits with a non-zero code.
#[macro_export]
macro_rules! fatalf { ($($a:tt)*) => {{ $crate::logger::log($crate::logger::Level::Fatal, file!(), line!(), format_args!($($a)*)); std::process::exit(255) }} }
/// `logger.Panicf`: logs and panics. For broken invariants only.
#[macro_export]
macro_rules! panicf { ($($a:tt)*) => {{ $crate::logger::log($crate::logger::Level::Panic, file!(), line!(), format_args!($($a)*)); panic!($($a)*) }} }

#[cfg(test)]
mod tests {
    use super::format_utc_millis;

    #[test]
    fn formats_utc_timestamps() {
        assert_eq!(format_utc_millis(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(format_utc_millis(1_709_210_096_789), "2024-02-29T12:34:56.789Z");
        assert_eq!(format_utc_millis(-1), "1969-12-31T23:59:59.999Z");
    }
}
