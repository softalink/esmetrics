//! The `_time` filters of `parser.go`.
use esm_runtime::gofmt::quote;
use esm_util::timeutil::parse_time_at;

use crate::Result;
use crate::filter::{Filter, TimeFilter};
use crate::lexer::Lexer;
use crate::numbers::{
    NSECS_PER_DAY, NSECS_PER_HOUR, NSECS_PER_MICROSECOND, NSECS_PER_MILLISECOND, NSECS_PER_MINUTE, NSECS_PER_SECOND,
    civil_from_days, days_from_civil, sub_no_overflow, try_parse_duration, try_parse_hhmm,
};

pub(crate) fn parse_time_filter(lex: &mut Lexer) -> Result<Filter> {
    if lex.is_keyword(&["day_range"]) {
        return parse_periodic_range(lex, "day_range", |s| {
            try_parse_hhmm(s).map(drop).ok_or_else(|| format!("cannot parse {} as 'hh:mm'", quote(s)))
        });
    }
    if lex.is_keyword(&["week_range"]) {
        return parse_periodic_range(lex, "week_range", |s| {
            let day = crate::lexer::to_lower(s);
            let days = ["sunday", "monday", "tuesday", "wednesday", "thursday", "friday", "saturday"];
            if days.iter().any(|d| day == *d || day == d[..3]) {
                return Ok(());
            }
            Err(format!("cannot parse {} as weekday", quote(s)))
        });
    }
    parse_time_range(lex).map(Filter::Time)
}

/// `day_range[08:00, 18:00)` or `week_range[Mon, Fri]`, with an optional offset.
fn parse_periodic_range(lex: &mut Lexer, name: &str, check: impl Fn(&str) -> Result<()>) -> Result<Filter> {
    lex.next_token();
    if !lex.is_keyword(&["[", "("]) {
        return Err(format!("missing '[' or '(' at {name} filter"));
    }
    let open = lex.take_token();
    let arg = |lex: &mut Lexer, what: &str| {
        lex.next_compound_token()
            .and_then(|s| check(&s).map(|()| s))
            .map_err(|e| format!("cannot read `{what}` arg at {name} filter: {e}"))
    };
    let start = arg(lex, "start")?;
    if !lex.is_keyword(&[","]) {
        return Err(format!("unexpected token {}; want ','", quote(&lex.token)));
    }
    lex.next_token();
    let end = arg(lex, "end")?;
    if !lex.is_keyword(&["]", ")"]) {
        return Err(format!("missing ']' or ')' after {name} filter"));
    }
    let close = lex.take_token();
    let mut offset = String::new();
    if lex.skip(&["offset"]) {
        let (_, s) = parse_duration(lex).map_err(|e| format!("cannot parse offset in {name} filter: {e}"))?;
        offset = format!(" offset {s}");
    }
    Ok(Filter::Text(format!("_time:{name}{open}{start}, {end}{close}{offset}")))
}

fn parse_time_range(lex: &mut Lexer) -> Result<TimeFilter> {
    if lex.is_keyword(&["offset"]) {
        let (offset, text) =
            parse_time_offset(lex).map_err(|e| format!("cannot parse offset for _time filter []: {e}"))?;
        return Ok(TimeFilter { min: i64::MIN, max: sub_no_overflow(lex.current_timestamp, offset), text });
    }
    let mut filter = parse_time_limits(lex)?;
    if !lex.is_keyword(&["offset"]) {
        return Ok(filter);
    }
    let (offset, text) = parse_time_offset(lex)
        .map_err(|e| format!("cannot parse offset for _time filter [_time:{}]: {e}", filter.text))?;
    filter.min = sub_no_overflow(filter.min, offset);
    filter.max = sub_no_overflow(filter.max, offset);
    filter.text = format!("{} {text}", filter.text);
    Ok(filter)
}

fn parse_time_offset(lex: &mut Lexer) -> Result<(i64, String)> {
    lex.next_token();
    let (d, s) = parse_duration(lex).map_err(|e| format!("cannot parse duration: {e}"))?;
    Ok((d, format!("offset {s}")))
}

fn parse_time_limits(lex: &mut Lexer) -> Result<TimeFilter> {
    if lex.is_keyword(&[">"]) {
        return parse_time_gt(lex);
    }
    if lex.is_keyword(&["<"]) {
        return parse_time_lt(lex);
    }
    if !lex.is_keyword(&["[", "("]) {
        return parse_time_eq(lex);
    }
    let open = lex.take_token();
    let (start, start_str) = parse_time(lex).map_err(|e| format!("cannot parse start time in _time filter: {e}"))?;
    if !lex.is_keyword(&[","]) {
        return Err(format!("unexpected token after start time in _time filter: {}; want ','", quote(&lex.token)));
    }
    lex.next_token();
    let (end, end_str) = parse_time(lex).map_err(|e| format!("cannot parse end time in _time filter: {e}"))?;
    if !lex.is_keyword(&["]", ")"]) {
        return Err(format!(
            "_time filter ends with unexpected token {}; it must end with ']' or ')'",
            quote(&lex.token)
        ));
    }
    let close = lex.take_token();
    Ok(TimeFilter {
        min: if open == "[" { start } else { start.wrapping_add(1) },
        max: if close == "]" { adjust_end_timestamp(end, &end_str) } else { end.wrapping_sub(1) },
        text: format!("{open}{start_str},{end_str}{close}"),
    })
}

fn parse_time_gt(lex: &mut Lexer) -> Result<TimeFilter> {
    lex.next_token();
    let or_equal = lex.skip(&["="]);
    let prefix = if or_equal { ">=" } else { ">" };
    let step = i64::from(!or_equal);
    if is_likely_timestamp(lex) {
        let (start, s) = parse_time(lex).map_err(|e| format!("cannot parse start time in _time filter: {e}"))?;
        return Ok(TimeFilter { min: start.wrapping_add(step), max: i64::MAX, text: format!("{prefix}{s}") });
    }
    let (d, s) = parse_filter_duration(lex)?;
    let max = sub_no_overflow(lex.current_timestamp, d.wrapping_add(step));
    Ok(TimeFilter { min: i64::MIN, max, text: format!("{prefix}{s}") })
}

fn parse_time_lt(lex: &mut Lexer) -> Result<TimeFilter> {
    lex.next_token();
    let or_equal = lex.skip(&["="]);
    let prefix = if or_equal { "<=" } else { "<" };
    if is_likely_timestamp(lex) {
        let (end, s) = parse_time(lex).map_err(|e| format!("cannot parse end time in _time filter: {e}"))?;
        let max = if or_equal { adjust_end_timestamp(end, &s) } else { end.wrapping_sub(1) };
        return Ok(TimeFilter { min: i64::MIN, max, text: format!("{prefix}{s}") });
    }
    let (d, s) = parse_filter_duration(lex)?;
    let d = d.wrapping_sub(i64::from(!or_equal));
    Ok(last_duration(lex, d, format!("{prefix}{s}")))
}

fn parse_time_eq(lex: &mut Lexer) -> Result<TimeFilter> {
    let prefix = if lex.skip(&["="]) { "=" } else { "" };
    if is_likely_timestamp(lex) {
        let (start, s) = parse_time(lex).map_err(|e| format!("cannot parse _time filter: {e}"))?;
        return Ok(TimeFilter { min: start, max: adjust_end_timestamp(start, &s), text: format!("{prefix}{s}") });
    }
    let (d, s) = parse_filter_duration(lex)?;
    Ok(last_duration(lex, d, format!("{prefix}{s}")))
}

/// The time range of the duration `d` before the current time.
fn last_duration(lex: &Lexer, d: i64, text: String) -> TimeFilter {
    let now = lex.current_timestamp;
    TimeFilter { min: sub_no_overflow(now, d), max: sub_no_overflow(now, 1), text }
}

fn parse_filter_duration(lex: &mut Lexer) -> Result<(i64, String)> {
    let (d, s) = parse_duration(lex).map_err(|e| format!("cannot parse duration at _time filter: {e}"))?;
    Ok((d.wrapping_abs(), s))
}

fn is_likely_timestamp(lex: &Lexer) -> bool {
    lex.is_keyword(&["now"]) || starts_with_year(&lex.token)
}

fn starts_with_year(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 4 && b[..4].iter().all(u8::is_ascii_digit) && matches!(b.get(4), None | Some(b'-' | b'+' | b'Z' | b'z'))
}

fn parse_time(lex: &mut Lexer) -> Result<(i64, String)> {
    let s = lex.next_compound_token()?;
    let nsecs = parse_time_at(&s, lex.current_timestamp).map_err(|e| format!("{e:#}"))?;
    Ok((nsecs, s))
}

pub(crate) fn parse_duration(lex: &mut Lexer) -> Result<(i64, String)> {
    let s = lex.next_compound_token()?;
    let d = try_parse_duration(&s).ok_or_else(|| format!("cannot parse duration {}", quote(&s)))?;
    Ok((d, s))
}

fn is_all_digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

fn strip_timezone_suffix(s: &str) -> &str {
    if let Some(s) = s.strip_suffix('Z') {
        return s;
    }
    let b = s.as_bytes();
    let Some(n) = b.len().checked_sub(6) else { return s };
    if matches!(b[n], b'-' | b'+') && b[n + 3] == b':' { &s[..n] } else { s }
}

/// The last nanosecond of the interval which starts at `t` and is written as `s`: a year, a day, a second etc.
fn adjust_end_timestamp(t: i64, s: &str) -> i64 {
    let s = strip_timezone_suffix(s);
    let days = t.div_euclid(NSECS_PER_DAY);
    let (y, m, d) = civil_from_days(days);
    // Go keeps the sign of the remainder.
    let nsec = t % NSECS_PER_DAY;
    let at = |y: i64, m: i64, d: i64| {
        days_from_civil(y, m, d).wrapping_mul(NSECS_PER_DAY).wrapping_add(nsec).wrapping_sub(1)
    };
    let plus = |d: i64| t.wrapping_add(d).wrapping_sub(1);
    if s.len() == 4 {
        return at(y + 1, m, d);
    }
    if is_all_digits(s) {
        return plus(match s.len() {
            0..=10 => NSECS_PER_SECOND,
            11..=13 => NSECS_PER_MILLISECOND,
            14..=16 => NSECS_PER_MICROSECOND,
            _ => 1,
        });
    }
    if s.as_bytes().get(4) != Some(&b'-') {
        return match s.split_once('.') {
            // A unix timestamp with fractional seconds.
            Some((int, frac)) if is_all_digits(int) && is_all_digits(frac) => plus(match frac.len() {
                3 => NSECS_PER_MILLISECOND,
                6 => NSECS_PER_MICROSECOND,
                _ => 1,
            }),
            _ => t,
        };
    }
    match s.len() {
        7 if d == 1 => at(y, m + 1, d),
        7 => at(y, m + 2, 0),
        10 => plus(NSECS_PER_DAY),
        13 => plus(NSECS_PER_HOUR),
        16 => plus(NSECS_PER_MINUTE),
        19 => plus(NSECS_PER_SECOND),
        23 => plus(NSECS_PER_MILLISECOND),
        26 => plus(NSECS_PER_MICROSECOND),
        _ => plus(1),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn end_timestamps() {
        let f = |s: &str, want: &str| {
            let t = parse_time_at(s, 0).unwrap();
            assert_eq!(adjust_end_timestamp(t, s) + 1, parse_time_at(want, 0).unwrap(), "{s}");
        };
        f("2025Z", "2026-01-01T00:00:00Z");
        f("2025-12Z", "2026-01-01T00:00:00Z");
        f("2025-02-28Z", "2025-03-01T00:00:00Z");
        f("2025-02-28T10Z", "2025-02-28T11:00:00Z");
        f("2025-02-28T10:59Z", "2025-02-28T11:00:00Z");
        f("2025-02-28T10:59:59Z", "2025-02-28T11:00:00Z");
        f("2025-02-28T10:59:59.123Z", "2025-02-28T10:59:59.124Z");
        f("2025-02+02:00", "2025-02-28T22:00:00Z");
    }
}
