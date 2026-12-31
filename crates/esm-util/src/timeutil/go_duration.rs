//! Go's `time.ParseDuration`.
use std::time::Duration;

use anyhow::{Result, anyhow};
use esm_runtime::flagutil::FlagValue;
use esm_runtime::gofmt::Quoted;

/// `time.ParseDuration`, in nanoseconds.
pub fn parse_go_duration(s: &str) -> Result<i64> {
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
