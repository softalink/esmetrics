//! Array flags: `-foo=a,b -foo=c`.
use std::time::Duration;

use super::value::parse_bool;
use super::{Bytes, FlagValue};
use crate::gofmt::{format_duration, quote, unquote};

const SUPPORTS_ARRAY: &str = "\nSupports `array` of values separated by comma or specified via multiple flags.";
const EMPTY_IS_DEFAULT: &str = "\nEmpty values are set to default value.";

fn parse_array_values(mut s: &str) -> Vec<String> {
    if s.is_empty() {
        return vec![String::new()];
    }
    let mut values = Vec::new();
    loop {
        let (v, tail) = next_value(s);
        values.push(v);
        if tail.is_empty() {
            return values;
        }
        s = tail.strip_prefix(',').unwrap_or(tail);
    }
}

fn next_value(s: &str) -> (String, &str) {
    let (v, tail) = next_value_maybe_quoted(s);
    let inner = |quote: char| v.strip_prefix(quote)?.strip_suffix(quote);
    let v = if v.starts_with('"') && v.ends_with('"') {
        // Fall back to stripping the quotes if `v` isn't a valid Go string literal.
        unquote(v).unwrap_or_else(|| inner('"').unwrap_or("").replace("\\\"", "\"").replace("\\\\", "\\"))
    } else if v.starts_with('\'') && v.ends_with('\'') {
        inner('\'').unwrap_or("").replace("\\'", "'").replace("\\\\", "\\")
    } else {
        v.to_owned()
    };
    (v, tail)
}

fn close_quote(c: u8) -> u8 {
    match c {
        b'[' => b']',
        b'{' => b'}',
        b'(' => b')',
        c => c,
    }
}

fn next_value_maybe_quoted(s: &str) -> (&str, &str) {
    let b = s.as_bytes();
    let mut idx = 0;
    loop {
        let Some(n) = b[idx..].iter().position(|c| b",\"'[{(".contains(c)) else { return (s, "") };
        idx += n;
        let c = b[idx];
        if c == b',' {
            return s.split_at(idx);
        }
        idx += 1;
        idx += index_close_quote(&b[idx..], close_quote(c));
    }
}

/// Returns the length of `s` up to and including `close`, or 0 if it is missing.
fn index_close_quote(s: &[u8], close: u8) -> usize {
    let mut idx = 0;
    if close == b'"' || close == b'\'' {
        loop {
            let Some(n) = s[idx..].iter().position(|&c| c == close) else { return 0 };
            idx += n;
            let backslashes = s[..idx].iter().rev().take_while(|&&c| c == b'\\').count();
            if backslashes % 2 == 1 {
                idx += 1;
                continue;
            }
            return idx + 1;
        }
    }
    loop {
        let Some(n) = s[idx..].iter().position(|c| b"\"'[{()}]".contains(c)) else { return 0 };
        idx += n;
        let c = s[idx];
        if c == close {
            return idx + 1;
        }
        idx += 1;
        let m = index_close_quote(&s[idx..], close_quote(c));
        if m == 0 {
            return 0;
        }
        idx += m;
    }
}

/// `GetOptionalArg`: the item at `idx`, the only item if there is just one, else `default`.
fn optional<T: Clone>(items: &[T], idx: usize, default: T) -> T {
    match items.get(idx) {
        Some(v) => v.clone(),
        None if items.len() == 1 => items[0].clone(),
        None => default,
    }
}

macro_rules! array_common {
    ($t:ident) => {
        fn parse(s: &str) -> Result<Self, String> {
            let mut a = $t::default();
            a.set(s)?;
            Ok(a)
        }
    };
}

/// A flag holding an array of strings. Items may contain commas inside quotes, `[]`, `()` or `{}`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ArrayString(pub Vec<String>);

impl std::ops::Deref for ArrayString {
    type Target = [String];
    fn deref(&self) -> &[String] {
        &self.0
    }
}

impl ArrayString {
    pub fn get_optional_arg(&self, idx: usize) -> &str {
        match self.0.get(idx) {
            Some(v) => v,
            None if self.0.len() == 1 => &self.0[0],
            None => "",
        }
    }
}

impl FlagValue for ArrayString {
    array_common!(ArrayString);

    fn set(&mut self, s: &str) -> Result<(), String> {
        self.0.extend(parse_array_values(s));
        Ok(())
    }

    fn to_flag_string(&self) -> String {
        let escape = |v: &String| if v.contains([',', '\'', '"', '{', '[', '(', '\n']) { quote(v) } else { v.clone() };
        self.0.iter().map(escape).collect::<Vec<_>>().join(",")
    }

    fn usage_suffix(_: &str, _: &Self, _: &str) -> String {
        "\nSupports an `array` of values separated by comma or specified via multiple flags.\nEach array item can \
         contain comma inside single-quoted or double-quoted string, {}, [] and () braces."
            .to_owned()
    }
}

/// A flag holding an array of booleans.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ArrayBool(pub Vec<bool>);

impl std::ops::Deref for ArrayBool {
    type Target = [bool];
    fn deref(&self) -> &[bool] {
        &self.0
    }
}

impl ArrayBool {
    pub fn get_optional_arg(&self, idx: usize) -> bool {
        optional(&self.0, idx, false)
    }
}

impl FlagValue for ArrayBool {
    const IS_BOOL: bool = true;
    array_common!(ArrayBool);

    fn set(&mut self, s: &str) -> Result<(), String> {
        for v in parse_array_values(s) {
            let v = if v.is_empty() { "false" } else { &v };
            let parsed = parse_bool(v).ok_or_else(|| format!("strconv.ParseBool: parsing {v:?}: invalid syntax"))?;
            self.0.push(parsed);
        }
        Ok(())
    }

    fn to_flag_string(&self) -> String {
        self.0.iter().map(ToString::to_string).collect::<Vec<_>>().join(",")
    }

    fn usage_suffix(_: &str, _: &Self, _: &str) -> String {
        format!("{SUPPORTS_ARRAY}\nEmpty values are set to false.")
    }
}

/// A flag holding an array of durations.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ArrayDuration {
    pub(crate) default_value: Duration,
    pub(crate) a: Vec<Duration>,
}

impl ArrayDuration {
    pub fn new(default_value: Duration) -> Self {
        Self { default_value, a: Vec::new() }
    }

    pub fn values(&self) -> &[Duration] {
        &self.a
    }

    pub fn get_optional_arg(&self, idx: usize) -> Duration {
        optional(&self.a, idx, self.default_value)
    }
}

impl FlagValue for ArrayDuration {
    array_common!(ArrayDuration);

    fn set(&mut self, s: &str) -> Result<(), String> {
        for v in parse_array_values(s) {
            let d = if v.is_empty() { self.default_value } else { Duration::parse(&v)? };
            self.a.push(d);
        }
        Ok(())
    }

    fn to_flag_string(&self) -> String {
        self.a.iter().map(|&d| format_duration(d)).collect::<Vec<_>>().join(",")
    }

    fn usage_suffix(_: &str, default: &Self, _: &str) -> String {
        format!(" (default {}){SUPPORTS_ARRAY}{EMPTY_IS_DEFAULT}", format_duration(default.default_value))
    }
}

/// A flag holding an array of ints.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ArrayInt {
    pub(crate) default_value: i64,
    pub(crate) a: Vec<i64>,
}

impl ArrayInt {
    pub fn new(default_value: i64) -> Self {
        Self { default_value, a: Vec::new() }
    }

    pub fn values(&self) -> &[i64] {
        &self.a
    }

    pub fn get_optional_arg(&self, idx: usize) -> i64 {
        optional(&self.a, idx, self.default_value)
    }
}

impl FlagValue for ArrayInt {
    array_common!(ArrayInt);

    fn set(&mut self, s: &str) -> Result<(), String> {
        for v in parse_array_values(s) {
            let n = if v.is_empty() {
                self.default_value
            } else {
                v.parse().map_err(|_| format!("strconv.Atoi: parsing {v:?}: invalid syntax"))?
            };
            self.a.push(n);
        }
        Ok(())
    }

    fn to_flag_string(&self) -> String {
        self.a.iter().map(ToString::to_string).collect::<Vec<_>>().join(",")
    }

    /// `hint` explains a default calculated at runtime (`NewArrayIntWithDynamicDefault`).
    fn usage_suffix(_: &str, default: &Self, hint: &str) -> String {
        let eq = if hint.is_empty() { "" } else { " = " };
        format!(" (default {}{eq}{hint}){SUPPORTS_ARRAY}{EMPTY_IS_DEFAULT}", default.default_value)
    }
}

/// A flag holding an array of sizes, see [`Bytes`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ArrayBytes {
    pub(crate) default_value: i64,
    pub(crate) a: Vec<Bytes>,
}

impl ArrayBytes {
    pub fn new(default_value: i64) -> Self {
        Self { default_value, a: Vec::new() }
    }

    pub fn get_optional_arg(&self, idx: usize) -> i64 {
        match self.a.get(idx) {
            Some(v) => v.n,
            None if self.a.len() == 1 => self.a[0].n,
            None => self.default_value,
        }
    }
}

impl FlagValue for ArrayBytes {
    array_common!(ArrayBytes);

    fn set(&mut self, s: &str) -> Result<(), String> {
        for v in parse_array_values(s) {
            let v = if v.is_empty() { self.default_value.to_string() } else { v };
            self.a.push(Bytes::parse(&v)?);
        }
        Ok(())
    }

    fn to_flag_string(&self) -> String {
        self.a.iter().map(Bytes::to_flag_string).collect::<Vec<_>>().join(",")
    }

    fn usage_suffix(_: &str, default: &Self, _: &str) -> String {
        format!(
            "\nSupports the following optional suffixes for size values: KB, MB, GB, TB, KiB, MiB, GiB, TiB. \
             (default {}){SUPPORTS_ARRAY}{EMPTY_IS_DEFAULT}",
            default.default_value
        )
    }
}

#[cfg(test)]
mod tests;
