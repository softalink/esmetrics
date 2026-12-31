//! `time.Parse` for the layouts `time.RFC3339` and `time.RFC3339Nano`.
use esm_runtime::gofmt::quote;

use super::{Location, Time, civil_from_days, days_from_civil};

struct Parser<'a> {
    value: &'a str,
    rest: &'a str,
    layout: &'a str,
}

impl<'a> Parser<'a> {
    fn error(&self, rest: &str, element: &str) -> String {
        format!(
            "parsing time {} as {}: cannot parse {} as {}",
            quote(self.value),
            quote(self.layout),
            quote(rest),
            quote(element)
        )
    }

    fn range_error(&self, what: &str) -> String {
        format!("parsing time {}: {what} out of range", quote(self.value))
    }

    fn literal(&mut self, s: &str) -> Result<(), String> {
        self.rest = self.rest.strip_prefix(s).ok_or_else(|| self.error(self.rest, s))?;
        Ok(())
    }

    /// Reads from `min` to `max` digits; `element` is their name in the layout.
    fn number(&mut self, min: usize, max: usize, element: &str) -> Result<i64, String> {
        let n = self.rest.bytes().take(max).take_while(u8::is_ascii_digit).count();
        let v = self.rest[..n].parse().ok().filter(|_| n >= min).ok_or_else(|| self.error(self.rest, element))?;
        self.rest = &self.rest[n..];
        Ok(v)
    }

    /// Fractional seconds are accepted after the seconds, though the layout may not have them.
    fn fraction(&mut self) -> u32 {
        let Some(digits) = self.rest.strip_prefix(['.', ',']) else { return 0 };
        let n = digits.bytes().take_while(u8::is_ascii_digit).count();
        if n == 0 {
            return 0;
        }
        self.rest = &digits[n..];
        format!("{:0<9}", &digits[..n.min(9)]).parse().unwrap_or(0)
    }

    /// The offset in seconds.
    fn offset(&mut self) -> Result<i64, String> {
        if let Some(rest) = self.rest.strip_prefix('Z') {
            self.rest = rest;
            return Ok(0);
        }
        let start: &'a str = self.rest;
        let b = start.as_bytes();
        let has_shape = b.len() >= 6 && matches!(b[0], b'+' | b'-') && b[3] == b':';
        if !has_shape || ![1, 2, 4, 5].iter().all(|i| b[*i].is_ascii_digit()) {
            return Err(self.error(start, "Z07:00"));
        }
        let two = |i: usize| i64::from(b[i] - b'0') * 10 + i64::from(b[i + 1] - b'0');
        let (hours, minutes) = (two(1), two(4));
        if hours > 24 {
            return Err(self.range_error("time zone offset hour"));
        }
        if minutes > 60 {
            return Err(self.range_error("time zone offset minute"));
        }
        self.rest = &start[6..];
        let secs = hours * 3600 + minutes * 60;
        Ok(if b[0] == b'-' { -secs } else { secs })
    }
}

/// `time.Parse(layout, s)`, where `layout` is [`RFC3339`](super::RFC3339) or
/// [`RFC3339_NANO`](super::RFC3339_NANO), which accept the same times.
pub fn parse_rfc3339(layout: &str, s: &str) -> Result<Time, String> {
    let mut p = Parser { value: s, rest: s, layout };
    let year = p.number(4, 4, "2006")?;
    p.literal("-")?;
    let month = p.number(2, 2, "01")?;
    if !(1..=12).contains(&month) {
        return Err(p.range_error("month"));
    }
    p.literal("-")?;
    let day = p.number(2, 2, "02")?;
    p.literal("T")?;
    let hour = p.number(1, 2, "15")?;
    if hour > 23 {
        return Err(p.range_error("hour"));
    }
    p.literal(":")?;
    let min = p.number(2, 2, "04")?;
    if min > 59 {
        return Err(p.range_error("minute"));
    }
    p.literal(":")?;
    let sec = p.number(2, 2, "05")?;
    if sec > 59 {
        return Err(p.range_error("second"));
    }
    let nanos = p.fraction();
    let has_z = p.rest.starts_with('Z');
    let offset = p.offset()?;
    if !p.rest.is_empty() {
        return Err(format!("parsing time {}: extra text: {}", quote(s), quote(p.rest)));
    }
    let days = days_from_civil(year, month, day);
    if civil_from_days(days) != (year, month, day) {
        return Err(p.range_error("day"));
    }
    let secs = days * 86_400 + hour * 3600 + min * 60 + sec - offset;
    let t = Time { secs, nanos, location: Location::Utc };
    if has_z {
        return Ok(t);
    }
    // Go uses the local zone if it has this offset at that time.
    let is_local = t.local().zone().1 == offset;
    Ok(t.in_location(if is_local { Location::Local } else { Location::Fixed(offset as i32) }))
}
