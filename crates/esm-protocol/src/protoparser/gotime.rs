//! `time.Parse` of Go for numeric and month-name layouts, returning unix milliseconds in UTC.
use anyhow::{Result, bail};

pub(crate) const RFC3339: &str = "2006-01-02T15:04:05Z07:00";

const MONTHS: [&str; 12] = [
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
const DAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];

/// The layout elements, longest first where they share a prefix.
const ELEMENTS: &[&str] = &[
    "January",
    "Jan",
    "Monday",
    "Mon",
    "MST",
    "2006",
    // Day of the year.
    "002",
    "__2",
    "01",
    "02",
    "_2",
    "03",
    "04",
    "05",
    "06",
    "15",
    "1",
    "2",
    "3",
    "4",
    "5",
    "PM",
    "pm",
    "Z07:00:00",
    "Z070000",
    "Z07:00",
    "Z0700",
    "Z07",
    "-07:00:00",
    "-070000",
    "-07:00",
    "-0700",
    "-07",
];

#[derive(Default)]
struct Time {
    year: i64,
    month: Option<i64>,
    day: Option<i64>,
    yday: Option<i64>,
    hour: i64,
    minute: i64,
    second: i64,
    nanos: i64,
    offset: i64,
    /// The value says it is UTC, whatever offset it also has.
    utc: bool,
    am: bool,
    pm: bool,
}

fn number(value: &mut &str, min: usize, max: usize) -> Result<i64> {
    let n = value.bytes().take(max).take_while(u8::is_ascii_digit).count();
    if n < min {
        bail!("cannot parse {value:?}");
    }
    let v = value[..n].parse()?;
    *value = &value[n..];
    Ok(v)
}

fn name(value: &mut &str, names: &[&str], short: bool) -> Result<i64> {
    for (i, name) in names.iter().enumerate() {
        let name = if short { &name[..3] } else { name };
        if value.get(..name.len()).is_some_and(|v| v.eq_ignore_ascii_case(name)) {
            *value = &value[name.len()..];
            return Ok(i as i64);
        }
    }
    bail!("cannot parse {value:?}")
}

fn zone(value: &mut &str, element: &str, t: &mut Time) -> Result<()> {
    if element.starts_with('Z')
        && let Some(rest) = value.strip_prefix('Z')
    {
        *value = rest;
        t.utc = true;
        return Ok(());
    }
    let sign = match value.as_bytes().first() {
        Some(b'+') => 1,
        Some(b'-') => -1,
        _ => bail!("cannot parse {value:?} as time zone"),
    };
    *value = &value[1..];
    let colons = element.contains(':');
    let fields = element[1..].replace(':', "").len() / 2;
    let mut seconds = 0;
    for (i, unit) in [3600, 60, 1].into_iter().take(fields).enumerate() {
        if colons && i > 0 {
            let Some(rest) = value.strip_prefix(':') else {
                bail!("cannot parse {value:?} as time zone");
            };
            *value = rest;
        }
        seconds += number(value, 2, 2)? * unit;
    }
    t.offset = sign * seconds;
    Ok(())
}

/// The length of the zone abbreviation at the start of `value`, as Go's `parseTimeZone` reads it.
fn zone_name_len(value: &str) -> Option<usize> {
    let b = value.as_bytes();
    // The length of a signed hour offset.
    let offset_len = |s: &[u8]| {
        let digits = s.get(1..).unwrap_or_default().iter().take_while(|c| c.is_ascii_digit()).count();
        let hours = std::str::from_utf8(&s[1..1 + digits]).ok()?.parse::<u32>().ok()?;
        (matches!(s[0], b'+' | b'-') && hours <= 23).then_some(1 + digits)
    };
    if value.starts_with("UTC") {
        return Some(3);
    }
    if b.len() < 3 {
        return None;
    }
    if value.starts_with("ChST") || value.starts_with("MeST") {
        return Some(4);
    }
    if value.starts_with("GMT") {
        return Some(3 + if b.len() > 3 { offset_len(&b[3..]).unwrap_or(0) } else { 0 });
    }
    if matches!(b[0], b'+' | b'-') {
        return offset_len(b);
    }
    match b.iter().take(6).take_while(|c| c.is_ascii_uppercase()).count() {
        3 => Some(3),
        4 if b[3] == b'T' || value.starts_with("WITA") => Some(4),
        5 if b[4] == b'T' => Some(5),
        _ => None,
    }
}

fn element(value: &mut &str, el: &str, t: &mut Time) -> Result<()> {
    match el {
        "2006" => t.year = number(value, 4, 4)?,
        "06" => {
            let y = number(value, 2, 2)?;
            t.year = if y >= 69 { 1900 + y } else { 2000 + y };
        }
        "January" => t.month = Some(name(value, &MONTHS, false)? + 1),
        "Jan" => t.month = Some(name(value, &MONTHS, true)? + 1),
        "01" => t.month = Some(below(number(value, 2, 2)?, 1, 13)?),
        "1" => t.month = Some(below(number(value, 1, 2)?, 1, 13)?),
        "Monday" => drop(name(value, &DAYS, false)?),
        "Mon" => drop(name(value, &DAYS, true)?),
        "02" => t.day = Some(number(value, 2, 2)?),
        "_2" => {
            *value = value.strip_prefix(' ').unwrap_or(value);
            t.day = Some(number(value, 1, 2)?);
        }
        "2" => t.day = Some(number(value, 1, 2)?),
        "002" => t.yday = Some(number(value, 3, 3)?),
        "__2" => {
            for _ in 0..2 {
                *value = value.strip_prefix(' ').unwrap_or(value);
            }
            t.yday = Some(number(value, 1, 3)?);
        }
        "15" => t.hour = below(number(value, 1, 2)?, 0, 24)?,
        "03" | "3" => {
            t.hour = number(value, if el == "03" { 2 } else { 1 }, 2)?;
            if t.hour > 12 {
                bail!("hour out of range");
            }
        }
        "04" => t.minute = below(number(value, 2, 2)?, 0, 60)?,
        "4" => t.minute = below(number(value, 1, 2)?, 0, 60)?,
        "05" | "5" => {
            t.second = below(number(value, if el == "05" { 2 } else { 1 }, 2)?, 0, 60)?;
        }
        // Unlike names, these must have the case of the layout.
        "PM" | "pm" => {
            let (am, pm) = if el == "PM" { ("AM", "PM") } else { ("am", "pm") };
            if let Some(rest) = value.strip_prefix(am) {
                (t.am, *value) = (true, rest);
            } else if let Some(rest) = value.strip_prefix(pm) {
                (t.pm, *value) = (true, rest);
            } else {
                bail!("cannot parse {value:?} as {el}");
            }
        }
        // Zone abbreviations don't move the time, as the local zone is taken to be UTC.
        "MST" => match zone_name_len(value) {
            Some(n) => {
                t.utc |= value.starts_with("UTC");
                *value = &value[n..];
            }
            None => bail!("cannot parse {value:?} as time zone"),
        },
        _ => zone(value, el, t)?,
    }
    Ok(())
}

/// `v`, which must be in `min..end`.
fn below(v: i64, min: i64, end: i64) -> Result<i64> {
    if !(min..end).contains(&v) {
        bail!("{v} is out of range");
    }
    Ok(v)
}

/// The length of the fraction element (`.000`, `,999`) at the start of `layout`, and whether
/// it needs exactly that many digits.
fn fraction_element(layout: &str) -> Option<(usize, bool)> {
    let rest = layout.strip_prefix(['.', ','])?;
    let digit = rest.chars().next().filter(|&c| c == '0' || c == '9')?;
    let n = rest.len() - rest.trim_start_matches(digit).len();
    // Followed by another digit, it isn't a fraction.
    (!rest[n..].starts_with(|c: char| c.is_ascii_digit())).then_some((n + 1, digit == '0'))
}

/// Consumes a fraction of a second: `fixed` digits, or if `None` any number of them or nothing.
fn fraction(value: &mut &str, fixed: Option<usize>, t: &mut Time) -> Result<()> {
    let rest = value.strip_prefix(['.', ',']);
    let n = rest.map_or(0, |r| r.bytes().take(fixed.unwrap_or(usize::MAX)).take_while(u8::is_ascii_digit).count());
    let Some(rest) = rest.filter(|_| n > 0 && fixed.is_none_or(|f| n == f)) else {
        if fixed.is_some() {
            bail!("cannot parse {value:?} as a fraction of a second");
        }
        return Ok(());
    };
    let digits = &rest[..n.min(9)];
    t.nanos = digits.parse::<i64>()? * 10i64.pow(9 - digits.len() as u32);
    *value = &rest[n..];
    Ok(())
}

/// The month and the day of the month, from the day of the year if the value has one.
fn date(t: &Time) -> Result<(i64, i64)> {
    let leap = t.year % 4 == 0 && (t.year % 100 != 0 || t.year % 400 == 0);
    let month_days = [31, 28 + i64::from(leap), 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    if t.month.is_some_and(|m| !(1..=12).contains(&m)) {
        bail!("month out of range");
    }
    let (month, day) = match t.yday {
        None => (t.month.unwrap_or(1), t.day.unwrap_or(1)),
        Some(yday) => {
            let (mut month, mut day) = (1, yday);
            for days in month_days {
                if day <= days {
                    break;
                }
                (month, day) = (month + 1, day - days);
            }
            if yday < 1 || month > 12 {
                bail!("day-of-year out of range");
            }
            if t.month.is_some_and(|m| m != month) {
                bail!("day-of-year does not match month");
            }
            if t.day.is_some_and(|d| d != day) {
                bail!("day-of-year does not match day");
            }
            (month, day)
        }
    };
    if day < 1 || day > month_days[month as usize - 1] {
        bail!("day out of range");
    }
    Ok((month, day))
}

/// Days since 1970-01-01 of a proleptic Gregorian date.
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * ((m + 9) % 12) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The element at the start of `layout`, if it isn't literal text.
fn element_at(layout: &str) -> Option<&'static str> {
    // Go reads `_2006` as a literal `_` and a year, not as `_2` and `006`.
    if layout.starts_with("_2006") {
        return None;
    }
    ELEMENTS.iter().copied().find(|el| {
        let short_name = matches!(*el, "Jan" | "Mon");
        layout.strip_prefix(el).is_some_and(|r| !short_name || !r.starts_with(|c: char| c.is_ascii_lowercase()))
    })
}

/// Whether the next element of `layout`, after any literal text, is a fraction.
fn next_is_fraction(layout: &str) -> bool {
    let mut starts = layout.char_indices().map(|(i, _)| &layout[i..]);
    starts
        .find_map(|rest| fraction_element(rest).map(|_| true).or_else(|| element_at(rest).map(|_| false)))
        .unwrap_or(false)
}

/// Parses `value` in the Go time format `layout`.
pub fn parse_millis(layout: &str, value: &str) -> Result<i64> {
    let mut t = Time::default();
    let (mut layout, mut value) = (layout, value);
    while !layout.is_empty() {
        if let Some((len, exact)) = fraction_element(layout) {
            fraction(&mut value, exact.then_some(len - 1), &mut t)?;
            layout = &layout[len..];
            continue;
        }
        if let Some(el) = element_at(layout) {
            element(&mut value, el, &mut t)?;
            layout = &layout[el.len()..];
            // A fraction the layout doesn't have may follow the seconds.
            if matches!(el, "05" | "5") && !next_is_fraction(layout) {
                fraction(&mut value, None, &mut t)?;
            }
            continue;
        }
        if layout.starts_with(' ') {
            if !value.is_empty() && !value.starts_with(' ') {
                bail!("cannot parse {value:?} as {layout:?}");
            }
            (layout, value) = (layout.trim_start_matches(' '), value.trim_start_matches(' '));
            continue;
        }
        let c = layout.chars().next().map_or(0, char::len_utf8);
        if !value.starts_with(&layout[..c]) {
            bail!("cannot parse {value:?} as {layout:?}");
        }
        value = &value[c..];
        layout = &layout[c..];
    }
    if !value.is_empty() {
        bail!("extra text: {value:?}");
    }
    if t.pm && t.hour < 12 {
        t.hour += 12;
    } else if t.am && t.hour == 12 {
        t.hour = 0;
    }
    let (month, day) = date(&t)?;
    if t.hour > 23 || t.minute > 59 || t.second > 59 {
        bail!("time out of range");
    }
    let secs = days_from_civil(t.year, month, day) * 86_400 + t.hour * 3600 + t.minute * 60 + t.second
        - if t.utc { 0 } else { t.offset };
    // Go computes `UnixNano() / 1e6`: it wraps outside 1678..2262 and truncates towards zero.
    Ok(secs.wrapping_mul(1_000_000_000).wrapping_add(t.nanos) / 1_000_000)
}
