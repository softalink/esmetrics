//! The parts of Go's `time` package the config and the flusher depend on.
use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use vm_runtime::flagutil::FlagValue;
use vm_runtime::gofmt::{Quoted, format_duration};

/// `time.ParseDuration`, in nanoseconds.
fn parse_duration(s: &str) -> Result<i64> {
    let (negative, abs) = match s.strip_prefix('-') {
        Some(rest) if !rest.starts_with(['+', '-']) => (true, rest),
        _ => (false, s),
    };
    // The duration flags parse the non-negative Go durations.
    match <Duration as FlagValue>::parse(abs) {
        Ok(d) => {
            let nanos = i64::try_from(d.as_nanos()).unwrap_or(i64::MAX);
            Ok(if negative { -nanos } else { nanos })
        }
        Err(_) => Err(duration_error(s)),
    }
}

/// The error of `time.ParseDuration` for the invalid `s`.
fn duration_error(s: &str) -> anyhow::Error {
    let q = Quoted(s);
    let is_number = |c: char| c.is_ascii_digit() || c == '.';
    let mut rest = s.strip_prefix(['+', '-']).unwrap_or(s);
    while !rest.is_empty() {
        let unit = rest.trim_start_matches(is_number);
        if !rest[..rest.len() - unit.len()].contains(|c: char| c.is_ascii_digit()) {
            break;
        }
        let end = unit.find(is_number).unwrap_or(unit.len());
        let (name, tail) = unit.split_at(end);
        if name.is_empty() {
            return anyhow!("time: missing unit in duration {q}");
        }
        if !["ns", "us", "\u{b5}s", "\u{3bc}s", "ms", "s", "m", "h"].contains(&name) {
            return anyhow!("time: unknown unit {} in duration {q}", Quoted(name));
        }
        rest = tail;
    }
    anyhow!("time: invalid duration {q}")
}

/// `time.Duration.String`.
pub(super) fn format_nanos(nanos: i64) -> String {
    let s = format_duration(Duration::from_nanos(nanos.unsigned_abs()));
    if nanos < 0 { format!("-{s}") } else { s }
}

/// An optional duration option of the config, in nanoseconds.
pub(super) fn duration_option(name: &str, value: &str) -> Result<Option<i64>> {
    if value.is_empty() {
        return Ok(None);
    }
    parse_duration(value).map(Some).with_context(|| format!("cannot parse `{name}: {}`", Quoted(value)))
}

/// Go's `time.Time.Truncate`, which counts from the year 1.
pub(super) fn truncate(nanos: i64, d: i64) -> i64 {
    const UNIX_EPOCH_NANOS_SINCE_YEAR_1: i128 = 62_135_596_800 * 1_000_000_000;
    nanos - (i128::from(nanos) + UNIX_EPOCH_NANOS_SINCE_YEAR_1).rem_euclid(i128::from(d)) as i64
}
