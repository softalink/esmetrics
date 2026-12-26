//! The types a [`Flag`](super::Flag) can hold.
use std::time::Duration;

use crate::gofmt::{format_duration, format_g};

/// A value that can be parsed from a flag string.
pub trait FlagValue: Clone + Send + Sync + 'static {
    /// Whether `-name` without a value means `-name=true`.
    const IS_BOOL: bool = false;
    /// The type shown by `-help`.
    const TYPE_NAME: &'static str = "value";
    /// `-help` shows the default unless it renders as this. `None` never shows it.
    const ZERO_STRING: Option<&'static str> = None;

    fn parse(s: &str) -> Result<Self, String>;

    /// Applies one occurrence of the flag: replaces the value, or appends to it for arrays.
    fn set(&mut self, s: &str) -> Result<(), String> {
        *self = Self::parse(s)?;
        Ok(())
    }

    /// Renders the value like Go's `flag.Value.String`.
    fn to_flag_string(&self) -> String {
        String::new()
    }

    /// Text appended to the flag description.
    fn usage_suffix(_name: &str, _default: &Self, _default_hint: &str) -> String {
        String::new()
    }
}

impl FlagValue for bool {
    const IS_BOOL: bool = true;
    const TYPE_NAME: &'static str = "";
    const ZERO_STRING: Option<&'static str> = Some("false");

    fn parse(s: &str) -> Result<Self, String> {
        parse_bool(s).ok_or_else(|| "parse error".into())
    }

    fn to_flag_string(&self) -> String {
        self.to_string()
    }
}

/// `strconv.ParseBool`.
pub(crate) fn parse_bool(s: &str) -> Option<bool> {
    match s {
        "1" | "t" | "T" | "true" | "TRUE" | "True" => Some(true),
        "0" | "f" | "F" | "false" | "FALSE" | "False" => Some(false),
        _ => None,
    }
}

macro_rules! from_str_flag {
    ($($t:ty => $type_name:literal, $zero:literal, $format:expr;)*) => { $(impl FlagValue for $t {
        const TYPE_NAME: &'static str = $type_name;
        const ZERO_STRING: Option<&'static str> = Some($zero);

        fn parse(s: &str) -> Result<Self, String> {
            s.parse().map_err(|_| "parse error".to_owned())
        }

        fn to_flag_string(&self) -> String {
            let format: fn(&$t) -> String = $format;
            format(self)
        }
    })* };
}
from_str_flag! {
    i64 => "int", "0", ToString::to_string;
    u64 => "uint", "0", ToString::to_string;
    usize => "uint", "0", ToString::to_string;
    f64 => "float", "0", |v| format_g(*v);
    String => "string", "", Clone::clone;
}

impl FlagValue for Duration {
    const TYPE_NAME: &'static str = "duration";
    const ZERO_STRING: Option<&'static str> = Some("0s");

    /// Parses non-negative Go durations such as `1h15m30.5s` or `300ms`.
    fn parse(s: &str) -> Result<Self, String> {
        parse_go_duration(s).ok_or_else(|| "parse error".into())
    }

    fn to_flag_string(&self) -> String {
        format_duration(*self)
    }
}

/// `time.ParseDuration` without negative values.
fn parse_go_duration(s: &str) -> Option<Duration> {
    let mut rest = s.strip_prefix('+').unwrap_or(s);
    if rest == "0" {
        return Some(Duration::ZERO);
    }
    if rest.is_empty() {
        return None;
    }
    let mut total: u64 = 0;
    while !rest.is_empty() {
        let int_len = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit()).len();
        let (int, tail) = rest.split_at(int_len);
        let (frac, tail) = match tail.strip_prefix('.') {
            Some(t) => t.split_at(t.len() - t.trim_start_matches(|c: char| c.is_ascii_digit()).len()),
            None => ("", tail),
        };
        if int.is_empty() && frac.is_empty() {
            return None;
        }
        let unit_len = tail.find(|c: char| c.is_ascii_digit() || c == '.').unwrap_or(tail.len());
        let unit: u64 = match &tail[..unit_len] {
            "ns" => 1,
            // U+00B5 is the micro sign, U+03BC is the Greek mu.
            "us" | "\u{b5}s" | "\u{3bc}s" => 1_000,
            "ms" => 1_000_000,
            "s" => 1_000_000_000,
            "m" => 60_000_000_000,
            "h" => 3_600_000_000_000,
            _ => return None,
        };
        let int: u64 = if int.is_empty() { 0 } else { int.parse().ok()? };
        let mut v = int.checked_mul(unit)?;
        if !frac.is_empty() {
            let f: f64 = format!("0.{frac}").parse().ok()?;
            v = v.checked_add((f * unit as f64) as u64)?;
        }
        total = total.checked_add(v)?;
        rest = &tail[unit_len..];
    }
    // Go durations are signed 64-bit nanoseconds.
    i64::try_from(total).ok()?;
    Some(Duration::from_nanos(total))
}
