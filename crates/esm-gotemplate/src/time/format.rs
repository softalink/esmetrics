//! `Time.Format`.
use std::fmt::{Display, Formatter, Write};

use super::Time;

/// The elements of a layout.
#[derive(Clone, Copy, PartialEq)]
enum Std {
    LongMonth,
    Month,
    NumMonth,
    ZeroMonth,
    LongWeekDay,
    WeekDay,
    Day,
    UnderDay,
    ZeroDay,
    UnderYearDay,
    ZeroYearDay,
    Hour,
    Hour12,
    ZeroHour12,
    Minute,
    ZeroMinute,
    Second,
    ZeroSecond,
    LongYear,
    Year,
    UpperPm,
    LowerPm,
    ZoneName,
    /// An offset: `Z` for UTC, a colon, and the smallest unit.
    Offset {
        z: bool,
        colon: bool,
        unit: Unit,
    },
    /// Fractional seconds: the separator, the number of digits, and whether trailing zeros are kept.
    Fraction {
        separator: char,
        digits: usize,
        zeros: bool,
    },
}

#[derive(Clone, Copy, PartialEq)]
enum Unit {
    Hours,
    Minutes,
    Seconds,
}

const fn offset(z: bool, colon: bool, unit: Unit) -> Std {
    Std::Offset { z, colon, unit }
}

/// The elements with a fixed text. Of those with a common start, the longer ones come first.
const FIXED: &[(&str, Std)] = &[
    ("January", Std::LongMonth),
    ("Jan", Std::Month),
    ("Monday", Std::LongWeekDay),
    ("Mon", Std::WeekDay),
    ("MST", Std::ZoneName),
    ("002", Std::ZeroYearDay),
    ("01", Std::ZeroMonth),
    ("02", Std::ZeroDay),
    ("03", Std::ZeroHour12),
    ("04", Std::ZeroMinute),
    ("05", Std::ZeroSecond),
    ("06", Std::Year),
    ("15", Std::Hour),
    ("1", Std::NumMonth),
    ("2006", Std::LongYear),
    ("2", Std::Day),
    ("__2", Std::UnderYearDay),
    ("_2", Std::UnderDay),
    ("3", Std::Hour12),
    ("4", Std::Minute),
    ("5", Std::Second),
    ("PM", Std::UpperPm),
    ("pm", Std::LowerPm),
    ("-070000", offset(false, false, Unit::Seconds)),
    ("-07:00:00", offset(false, true, Unit::Seconds)),
    ("-0700", offset(false, false, Unit::Minutes)),
    ("-07:00", offset(false, true, Unit::Minutes)),
    ("-07", offset(false, false, Unit::Hours)),
    ("Z070000", offset(true, false, Unit::Seconds)),
    ("Z07:00:00", offset(true, true, Unit::Seconds)),
    ("Z0700", offset(true, false, Unit::Minutes)),
    ("Z07:00", offset(true, true, Unit::Minutes)),
    ("Z07", offset(true, false, Unit::Hours)),
];

/// The element at the start of `s`, and its length.
fn element_at(s: &str) -> Option<(Std, usize)> {
    if let Some(rest) = s.strip_prefix(['.', ',']) {
        let digit = rest.chars().next().filter(|c| matches!(c, '0' | '9'))?;
        let digits = rest.len() - rest.trim_start_matches(digit).len();
        if rest[digits..].starts_with(|c: char| c.is_ascii_digit()) {
            return None;
        }
        let separator = if s.starts_with('.') { '.' } else { ',' };
        return Some((Std::Fraction { separator, digits, zeros: digit == '0' }, digits + 1));
    }
    // In `_2006` the underscore is literal.
    if s.starts_with("_2006") {
        return None;
    }
    let (text, std) = FIXED.iter().find(|(text, _)| s.starts_with(text))?;
    let is_short_name = matches!(std, Std::Month | Std::WeekDay);
    if is_short_name && s[text.len()..].starts_with(|c: char| c.is_ascii_lowercase()) {
        return None;
    }
    Some((*std, text.len()))
}

pub(crate) const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];
pub(crate) const WEEKDAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];

/// Go's `appendInt`: the sign, then at least `width` digits.
fn push_int(out: &mut String, n: i64, width: usize) {
    if n < 0 {
        out.push('-');
    }
    // Writing to a String can't fail.
    let _ = write!(out, "{:0width$}", n.unsigned_abs());
}

fn push_offset(out: &mut String, offset: i64, z: bool, colon: bool, unit: Unit) {
    if z && offset == 0 {
        out.push('Z');
        return;
    }
    let minutes = offset / 60;
    out.push(if minutes < 0 { '-' } else { '+' });
    let sep = if colon { ":" } else { "" };
    push_int(out, minutes.abs() / 60, 2);
    if unit != Unit::Hours {
        out.push_str(sep);
        push_int(out, minutes.abs() % 60, 2);
    }
    if unit == Unit::Seconds {
        out.push_str(sep);
        push_int(out, offset.abs() % 60, 2);
    }
}

fn push_fraction(out: &mut String, nanos: u32, separator: char, digits: usize, zeros: bool) {
    let s = format!("{nanos:09}");
    let mut s = &s[..digits.min(9)];
    if !zeros {
        s = s.trim_end_matches('0');
        if s.is_empty() {
            return;
        }
    }
    out.push(separator);
    out.push_str(s);
}

impl Time {
    /// `Time.Format`.
    pub fn format(self, layout: &str) -> String {
        let c = self.civil();
        let (zone_name, offset, _) = self.zone();
        let (hour, min, sec) = (c.secs / 3600, c.secs / 60 % 60, c.secs % 60);
        let hour12 = if hour % 12 == 0 { 12 } else { hour % 12 };
        let month = MONTHS[(c.month - 1) as usize];
        let weekday = WEEKDAYS[c.weekday as usize];
        let mut out = String::with_capacity(layout.len() + 10);
        let mut rest = layout;
        while let Some(ch) = rest.chars().next() {
            let Some((std, len)) = element_at(rest) else {
                out.push(ch);
                rest = &rest[ch.len_utf8()..];
                continue;
            };
            rest = &rest[len..];
            match std {
                Std::LongMonth => out.push_str(month),
                Std::Month => out.push_str(&month[..3]),
                Std::NumMonth => push_int(&mut out, c.month, 0),
                Std::ZeroMonth => push_int(&mut out, c.month, 2),
                Std::LongWeekDay => out.push_str(weekday),
                Std::WeekDay => out.push_str(&weekday[..3]),
                Std::Day => push_int(&mut out, c.day, 0),
                Std::UnderDay => _ = write!(out, "{:2}", c.day),
                Std::ZeroDay => push_int(&mut out, c.day, 2),
                Std::UnderYearDay => _ = write!(out, "{:3}", c.year_day),
                Std::ZeroYearDay => push_int(&mut out, c.year_day, 3),
                Std::Hour => push_int(&mut out, hour, 2),
                Std::Hour12 => push_int(&mut out, hour12, 0),
                Std::ZeroHour12 => push_int(&mut out, hour12, 2),
                Std::Minute => push_int(&mut out, min, 0),
                Std::ZeroMinute => push_int(&mut out, min, 2),
                Std::Second => push_int(&mut out, sec, 0),
                Std::ZeroSecond => push_int(&mut out, sec, 2),
                Std::LongYear => push_int(&mut out, c.year, 4),
                Std::Year => push_int(&mut out, c.year.abs() % 100, 2),
                Std::UpperPm => out.push_str(if hour >= 12 { "PM" } else { "AM" }),
                Std::LowerPm => out.push_str(if hour >= 12 { "pm" } else { "am" }),
                Std::ZoneName if zone_name.is_empty() => push_offset(&mut out, offset, false, false, Unit::Minutes),
                Std::ZoneName => out.push_str(&zone_name),
                Std::Offset { z, colon, unit } => push_offset(&mut out, offset, z, colon, unit),
                Std::Fraction { separator, digits, zeros } => {
                    push_fraction(&mut out, self.nanosecond(), separator, digits, zeros);
                }
            }
        }
        out
    }
}

/// `Time.String`.
impl Display for Time {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.pad(&self.format("2006-01-02 15:04:05.999999999 -0700 MST"))
    }
}
