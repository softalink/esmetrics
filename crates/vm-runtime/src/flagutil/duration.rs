//! `flagutil.RetentionDuration` and `flagutil.ExtendedDuration`.
use std::time::Duration;

use super::FlagValue;

const MAX_MONTHS: i64 = 12 * 100;
const MSECS_PER_31_DAYS: i64 = 31 * 24 * 3600 * 1000;

/// `metricsql.PositiveDurationValue`, in milliseconds: combined durations such as `2h5m` or `1.5d`.
fn positive_duration_value(s: &str) -> Result<i64, String> {
    if s.is_empty() {
        return Err("duration cannot be empty".into());
    }
    if s.ends_with(|c: char| c.is_ascii_digit() || c == '.')
        && let Ok(secs) = s.parse::<f64>()
    {
        return non_negative((secs * 1000.0) as i64, s);
    }
    let (mut rest, mut total, mut is_minus) = (s, 0.0, false);
    while !rest.is_empty() {
        let n = scan_single_duration(rest).ok_or_else(|| format!("cannot parse duration {rest:?}"))?;
        let (part, tail) = rest.split_at(n);
        rest = tail;
        let mut d = parse_single_duration(part)?;
        if is_minus && d > 0.0 {
            d = -d;
        }
        total += d;
        is_minus |= d < 0.0;
    }
    // The cast saturates, which truncates too big durations.
    non_negative(total as i64, s)
}

fn non_negative(d: i64, s: &str) -> Result<i64, String> {
    if d < 0 { Err(format!("duration cannot be negative; got {s:?}")) } else { Ok(d) }
}

fn scan_single_duration(s: &str) -> Option<usize> {
    let b = s.as_bytes();
    let skip_digits = |mut i: usize| {
        while b.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
        i
    };
    let sign = usize::from(b.first() == Some(&b'-'));
    if &s[sign..] == "$__interval" {
        return Some(s.len());
    }
    let mut i = skip_digits(sign);
    if i == 0 {
        return None;
    }
    if b.get(i) == Some(&b'.') {
        i = skip_digits(i + 1);
    }
    let unit = b.get(i)?.to_ascii_lowercase();
    match unit {
        b'm' => match b.get(i + 1).map(u8::to_ascii_lowercase) {
            Some(b's') => Some(i + 2),
            // Mi and MB are size suffixes.
            Some(b'i' | b'b') => None,
            // Big M means 1e6.
            _ => (b[i] == b'm').then_some(i + 1),
        },
        b's' | b'h' | b'd' | b'w' | b'y' | b'i' => Some(i + 1),
        _ => None,
    }
}

fn parse_single_duration(s: &str) -> Result<f64, String> {
    // The step is zero here.
    if s == "$__interval" {
        return Ok(0.0);
    }
    let s = s.to_ascii_lowercase();
    let head = &s[..s.len() - 1];
    let number = head.strip_suffix('m').unwrap_or(head);
    let f: f64 = number.parse().map_err(|_| format!("cannot parse duration {s:?}"))?;
    let scale = match &s[number.len()..] {
        "ms" => 1.0,
        "s" => 1e3,
        "m" => 60e3,
        "h" => 3600e3,
        "d" => 24.0 * 3600e3,
        "w" => 7.0 * 24.0 * 3600e3,
        "y" => 365.0 * 24.0 * 3600e3,
        "i" => 0.0,
        _ => return Err(format!("invalid duration suffix in {s:?}")),
    };
    Ok(scale * f)
}

/// Implements what both duration flags share.
macro_rules! duration_flag {
    ($t:ident) => {
        impl $t {
            /// Parses a default value. Panics if it is invalid.
            pub fn new(default_value: &str) -> Self {
                Self::parse(default_value)
                    .unwrap_or_else(|e| panic!("BUG: can not parse default value {default_value}: {e}"))
            }

            pub fn duration(&self) -> Duration {
                Duration::from_millis(self.msecs.unsigned_abs())
            }

            pub fn milliseconds(&self) -> i64 {
                self.msecs
            }

            /// `MarshalJSON`: the original string.
            pub fn marshal_json(&self) -> String {
                serde_json::Value::from(self.value_string.as_str()).to_string()
            }

            /// `UnmarshalJSON`.
            pub fn unmarshal_json(&mut self, data: &str) -> Result<(), String> {
                let s: String = serde_json::from_str(data).map_err(|e| e.to_string())?;
                self.set(&s)
            }
        }
    };
}

/// A retention period. A value without a unit counts months of 31 days; `m` (minutes) is rejected.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RetentionDuration {
    msecs: i64,
    value_string: String,
}
duration_flag!(RetentionDuration);

impl FlagValue for RetentionDuration {
    const ZERO_STRING: Option<&'static str> = Some("");

    fn parse(value: &str) -> Result<Self, String> {
        let done = |msecs, value_string: String| Ok(Self { msecs, value_string });
        if value.is_empty() {
            return Ok(Self::default());
        }
        let months_text = value.strip_suffix('M');
        // A number without a unit counts months too, for backwards compatibility.
        let months = match months_text {
            Some(text) => Some(text.parse::<f64>().map_err(|e| format!("cannot parse months from {value:?}: {e}"))?),
            None => value.parse::<f64>().ok(),
        };
        if let Some(months) = months {
            if months > MAX_MONTHS as f64 {
                return Err(format!("duration months must be smaller than {MAX_MONTHS}; got {months}"));
            }
            if months < 0.0 {
                return Err(format!("duration months cannot be negative; got {months}"));
            }
            return done((months * MSECS_PER_31_DAYS as f64) as i64, value.to_owned());
        }
        let value = value.to_lowercase();
        if value.ends_with('m') {
            return Err(format!(
                "duration in months must be set with capital `M` suffix, lower case `m` means minutes and not allowed; got {value}"
            ));
        }
        let msecs = positive_duration_value(&value)?;
        if msecs / MSECS_PER_31_DAYS > MAX_MONTHS {
            return Err(format!(
                "duration must be smaller than {MAX_MONTHS} months; got approx {} months",
                msecs / MSECS_PER_31_DAYS
            ));
        }
        done(msecs, value)
    }

    fn to_flag_string(&self) -> String {
        self.value_string.clone()
    }

    fn usage_suffix(_: &str, _: &Self, _: &str) -> String {
        "\nThe following optional suffixes are supported: s (second), h (hour), d (day), w (week), M (month), \
         y (year). If suffix isn't set, then the duration is counted in months"
            .to_owned()
    }
}

/// A duration which requires explicit unit suffixes (`s`, `m`, `h`, `d`, `w`, `y`), except for `0`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ExtendedDuration {
    msecs: i64,
    value_string: String,
}
duration_flag!(ExtendedDuration);

impl FlagValue for ExtendedDuration {
    const ZERO_STRING: Option<&'static str> = Some("");

    fn parse(value: &str) -> Result<Self, String> {
        if value.is_empty() {
            return Ok(Self::default());
        }
        if let Ok(f) = value.parse::<f64>() {
            if f != 0.0 {
                return Err(format!(
                    "duration value must have a unit suffix (s, m, h, d, w, y); got bare number {value:?} (0 is allowed)"
                ));
            }
            return Ok(Self { msecs: 0, value_string: value.to_owned() });
        }
        let value = value.to_lowercase();
        let msecs = positive_duration_value(&value).map_err(|e| format!("cannot parse duration {value:?}: {e}"))?;
        Ok(Self { msecs, value_string: value })
    }

    fn to_flag_string(&self) -> String {
        self.value_string.clone()
    }

    fn usage_suffix(_: &str, _: &Self, _: &str) -> String {
        "\nThe following unit suffixes are required: s (second), m (minute), h (hour), d (day), w (week), y (year). \
         Bare numbers without units are not allowed (except 0)"
            .to_owned()
    }
}

#[cfg(test)]
mod tests;
