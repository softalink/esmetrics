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

/// The magnitude of `strconv.ParseUint(s, 0, 64)`: a `0b`, `0o`, `0x` or `0` prefix selects the
/// base, and underscores may separate the digits and follow the prefix.
fn parse_go_uint(s: &str) -> Result<u64, String> {
    let syntax = || "parse error".to_owned();
    let b = s.as_bytes();
    let (base, mut digits, has_prefix) = match b {
        [b'0', p, rest @ ..] if !rest.is_empty() && matches!(p | 0x20, b'b' | b'o' | b'x') => {
            let base = match p | 0x20 {
                b'b' => 2,
                b'o' => 8,
                _ => 16,
            };
            (base, rest, true)
        }
        [b'0', rest @ ..] if !rest.is_empty() => (8, rest, true),
        _ => (10, b, false),
    };
    let mut value: u64 = 0;
    let mut overflow = false;
    // Whether an underscore may come next.
    let mut after_digit = has_prefix;
    let mut digit_count = 0;
    while let Some((&c, rest)) = digits.split_first() {
        digits = rest;
        if c == b'_' {
            if !after_digit {
                return Err(syntax());
            }
            after_digit = false;
            continue;
        }
        let d = char::from(c).to_digit(base).ok_or_else(syntax)?;
        after_digit = true;
        digit_count += 1;
        match value.checked_mul(u64::from(base)).and_then(|v| v.checked_add(u64::from(d))) {
            Some(v) => value = v,
            None => overflow = true,
        }
    }
    // The `0` of an octal number counts as a digit, so `0_` alone ends in an underscore.
    if !after_digit || (digit_count == 0 && base != 8) {
        return Err(syntax());
    }
    if overflow {
        return Err("value out of range".to_owned());
    }
    Ok(value)
}

/// `strconv.ParseInt(s, 0, 64)`, as the `flag` package parses integers.
fn parse_go_int(s: &str) -> Result<i64, String> {
    let (negative, magnitude) = match s.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, s.strip_prefix('+').unwrap_or(s)),
    };
    let value = parse_go_uint(magnitude)?;
    let value = if negative { 0i64.checked_sub_unsigned(value) } else { i64::try_from(value).ok() };
    value.ok_or_else(|| "value out of range".to_owned())
}

fn parse_uint_as<T: TryFrom<u64>>(s: &str) -> Result<T, String> {
    T::try_from(parse_go_uint(s)?).map_err(|_| "value out of range".to_owned())
}

macro_rules! from_str_flag {
    ($($t:ty => $type_name:literal, $zero:literal, $parse:expr, $format:expr;)*) => { $(impl FlagValue for $t {
        const TYPE_NAME: &'static str = $type_name;
        const ZERO_STRING: Option<&'static str> = Some($zero);

        fn parse(s: &str) -> Result<Self, String> {
            let parse: fn(&str) -> Result<$t, String> = $parse;
            parse(s)
        }

        fn to_flag_string(&self) -> String {
            let format: fn(&$t) -> String = $format;
            format(self)
        }
    })* };
}
from_str_flag! {
    i64 => "int", "0", parse_go_int, ToString::to_string;
    u64 => "uint", "0", parse_go_uint, ToString::to_string;
    usize => "uint", "0", parse_uint_as, ToString::to_string;
    f64 => "float", "0", |s| s.parse().map_err(|_| "parse error".to_owned()), |v| format_g(*v);
    String => "string", "", |s| Ok(s.to_owned()), Clone::clone;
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
    const LIMIT: u64 = 1 << 63;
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
        let mut v = int.checked_mul(unit).filter(|&v| v <= LIMIT)?;
        let (fraction, scale) = leading_fraction(frac);
        if fraction > 0 {
            // The same float operations as Go, so the rounding matches.
            v += (fraction as f64 * (unit as f64 / scale)) as u64;
            if v > LIMIT {
                return None;
            }
        }
        total = total.checked_add(v).filter(|&v| v <= LIMIT)?;
        rest = &tail[unit_len..];
    }
    // Go durations are signed 64-bit nanoseconds.
    i64::try_from(total).ok()?;
    Some(Duration::from_nanos(total))
}

/// Go's `leadingFraction`: the digits after the point as an integer and its power of ten. Digits
/// which don't fit are dropped.
fn leading_fraction(digits: &str) -> (u64, f64) {
    let (mut value, mut scale) = (0u64, 1.0f64);
    for c in digits.bytes() {
        if value > (1 << 63) / 10 {
            break;
        }
        let next = value * 10 + u64::from(c - b'0');
        if next > 1 << 63 {
            break;
        }
        value = next;
        scale *= 10.0;
    }
    (value, scale)
}
