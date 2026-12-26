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
    pm: Option<bool>,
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

fn element(value: &mut &str, el: &str, t: &mut Time) -> Result<()> {
    match el {
        "2006" => t.year = number(value, 4, 4)?,
        "06" => {
            let y = number(value, 2, 2)?;
            t.year = if y >= 69 { 1900 + y } else { 2000 + y };
        }
        "January" => t.month = Some(name(value, &MONTHS, false)? + 1),
        "Jan" => t.month = Some(name(value, &MONTHS, true)? + 1),
        "01" => t.month = Some(number(value, 2, 2)?),
        "1" => t.month = Some(number(value, 1, 2)?),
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
        "15" => t.hour = number(value, 1, 2)?,
        "03" | "3" => {
            t.hour = number(value, if el == "03" { 2 } else { 1 }, 2)?;
            if t.hour > 12 {
                bail!("hour out of range");
            }
        }
        "04" => t.minute = number(value, 2, 2)?,
        "4" => t.minute = number(value, 1, 2)?,
        "05" | "5" => {
            t.second = number(value, if el == "05" { 2 } else { 1 }, 2)?;
        }
        // Unlike names, these must have the case of the layout.
        "PM" | "pm" => {
            let (am, pm) = if el == "PM" { ("AM", "PM") } else { ("am", "pm") };
            if let Some(rest) = value.strip_prefix(am) {
                (t.pm, *value) = (Some(false), rest);
            } else if let Some(rest) = value.strip_prefix(pm) {
                (t.pm, *value) = (Some(true), rest);
            } else {
                bail!("cannot parse {value:?} as {el}");
            }
        }
        // Zone abbreviations other than UTC carry no offset.
        "MST" => {
            let n = value.bytes().take(5).take_while(u8::is_ascii_uppercase).count();
            if n < 3 {
                bail!("cannot parse {value:?} as time zone");
            }
            *value = &value[n..];
        }
        _ => zone(value, el, t)?,
    }
    Ok(())
}

/// Consumes an optional fraction of a second.
fn fraction(value: &mut &str, t: &mut Time) -> Result<()> {
    let Some(rest) = value.strip_prefix(['.', ',']) else { return Ok(()) };
    let n = rest.bytes().take_while(u8::is_ascii_digit).count();
    if n == 0 {
        return Ok(());
    }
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

pub(crate) fn parse_millis(layout: &str, value: &str) -> Result<i64> {
    let mut t = Time::default();
    let (mut layout, mut value) = (layout, value);
    while !layout.is_empty() {
        // Go reads `_2006` as a literal `_` and a year, not as `_2` and `006`.
        let element_at_start = ELEMENTS.iter().find(|el| layout.starts_with(**el));
        if let Some(el) = element_at_start.filter(|_| !layout.starts_with("_2006")) {
            element(&mut value, el, &mut t)?;
            layout = &layout[el.len()..];
            if matches!(*el, "05" | "5") {
                // An explicit fraction in the layout, or an implicit one in the value.
                let frac = layout.strip_prefix(['.', ',']).filter(|r| r.starts_with(['0', '9']));
                if let Some(rest) = frac {
                    let digit = if rest.starts_with('0') { '0' } else { '9' };
                    layout = rest.trim_start_matches(digit);
                }
                fraction(&mut value, &mut t)?;
            }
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
    if let Some(pm) = t.pm {
        t.hour = t.hour % 12 + if pm { 12 } else { 0 };
    }
    let (month, day) = date(&t)?;
    if t.hour > 23 || t.minute > 59 || t.second > 59 {
        bail!("time out of range");
    }
    let secs = days_from_civil(t.year, month, day) * 86_400 + t.hour * 3600 + t.minute * 60 + t.second - t.offset;
    // Go truncates `UnixNano() / 1e6` towards zero.
    let nanos = i128::from(secs) * 1_000_000_000 + i128::from(t.nanos);
    Ok((nanos / 1_000_000) as i64)
}
