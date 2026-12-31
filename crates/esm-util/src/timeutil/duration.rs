//! Prometheus-style durations. The parser is a port of `metricsql.DurationValue`.
use anyhow::{Result, anyhow, bail};
use esm_runtime::gofmt::Quoted;

pub(super) const MIN_VALID_MILLI: i64 = i64::MIN / 1_000_000;
pub(super) const MAX_VALID_MILLI: i64 = i64::MAX / 1_000_000;

/// Parses a duration in Prometheus format and returns it in nanoseconds. It may be negative.
pub fn parse_duration(s: &str) -> Result<i64> {
    let ms = duration_value(s)?;
    if !(MIN_VALID_MILLI..=MAX_VALID_MILLI).contains(&ms) {
        bail!("duration {} must be in the range [-2562047h47m16.854s, 2562047h47m16.854s]", Quoted(s));
    }
    Ok(ms * 1_000_000)
}

/// Returns the duration in milliseconds. It may be combined, i.e. `2h5m`, `-2h5m` or `2h-5m`.
fn duration_value(s: &str) -> Result<i64> {
    let Some(&last) = s.as_bytes().last() else {
        bail!("duration cannot be empty");
    };
    // A floating-point number of seconds.
    if (last.is_ascii_digit() || last == b'.')
        && let Ok(d) = s.parse::<f64>()
        // Go fails for numbers out of range.
        && d.is_finite()
    {
        return Ok((d * 1000.0) as i64);
    }
    let mut is_minus = false;
    let mut d = 0.0;
    let mut rest = s;
    while !rest.is_empty() {
        let n =
            scan_single_duration(rest.as_bytes()).ok_or_else(|| anyhow!("cannot parse duration {}", Quoted(rest)))?;
        let (ds, tail) = rest.split_at(n);
        rest = tail;
        let mut local = parse_single_duration(ds)?;
        if is_minus && local > 0.0 {
            local = -local;
        }
        d += local;
        if local < 0.0 {
            is_minus = true;
        }
    }
    // Too big durations are truncated by the saturating cast.
    Ok(d as i64)
}

fn parse_single_duration(s: &str) -> Result<f64> {
    if s == "$__interval" {
        // The step is always zero here.
        return Ok(0.0);
    }
    let s = s.to_lowercase();
    let num = &s[..s.len() - 1];
    // Strip the trailing m if the duration is in ms.
    let num = num.strip_suffix('m').unwrap_or(num);
    let f: f64 = num.parse().map_err(|err| anyhow!("cannot parse duration {s:?}: {err}"))?;
    let mp: f64 = match &s[num.len()..] {
        "ms" => 1.0,
        "s" => 1e3,
        "m" => 60e3,
        "h" => 3600e3,
        "d" => 24.0 * 3600e3,
        "w" => 7.0 * 24.0 * 3600e3,
        "y" => 365.0 * 24.0 * 3600e3,
        "i" => 0.0,
        _ => bail!("invalid duration suffix in {s:?}"),
    };
    Ok(mp * f)
}

/// Returns the length of the duration at the start of `s`.
fn scan_single_duration(s: &[u8]) -> Option<usize> {
    let mut i = usize::from(s.first() == Some(&b'-'));
    if &s[i..] == b"$__interval" {
        return Some(s.len());
    }
    let digits = |from: usize| from + s[from..].iter().take_while(|c| c.is_ascii_digit()).count();
    i = digits(i);
    if i == 0 || i == s.len() {
        return None;
    }
    if s[i] == b'.' {
        i = digits(i + 1);
        if i == s.len() {
            return None;
        }
    }
    match s[i].to_ascii_lowercase() {
        b'm' => match s.get(i + 1).map(u8::to_ascii_lowercase) {
            Some(b's') => Some(i + 2),
            // Not a duration, but a Mi or MB suffix.
            Some(b'i' | b'b') => None,
            // A big M means 1e6.
            _ => (s[i] == b'm').then_some(i + 1),
        },
        b's' | b'h' | b'd' | b'w' | b'y' | b'i' => Some(i + 1),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECOND: i64 = 1_000_000_000;
    const MINUTE: i64 = 60 * SECOND;
    const HOUR: i64 = 60 * MINUTE;
    const MIN_VALID_SECOND: i64 = i64::MIN / 1_000_000_000;
    const MAX_VALID_SECOND: i64 = i64::MAX / 1_000_000_000;

    fn check(s: &str, expected: i64) {
        assert_eq!(super::parse_duration(s).unwrap(), expected, "parse_duration({s:?})");
    }

    #[test]
    fn parse_duration() {
        check("0", 0);
        check("1s", SECOND);
        check("1m", MINUTE);
        check("1h", HOUR);
        check("1d", HOUR * 24);
        check("1w", HOUR * 24 * 7);
        check("1m30s", MINUTE + SECOND * 30);
        check("-1m30s", -(MINUTE + SECOND * 30));
        check("1d-4h", HOUR * 20);
    }

    #[test]
    fn parse_duration_limits() {
        let f = check;
        f(&format!("{MIN_VALID_MILLI}ms"), MIN_VALID_MILLI * 1_000_000);
        f(&format!("{MAX_VALID_MILLI}ms"), MAX_VALID_MILLI * 1_000_000);

        f(&format!("{MIN_VALID_SECOND}s"), MIN_VALID_SECOND * SECOND);
        f(&format!("{MAX_VALID_SECOND}s"), MAX_VALID_SECOND * SECOND);

        // When no unit is specified, seconds are assumed.
        f(&format!("{MIN_VALID_SECOND}"), MIN_VALID_SECOND * SECOND);
        f(&format!("{MAX_VALID_SECOND}"), MAX_VALID_SECOND * SECOND);

        let min_minute = MIN_VALID_SECOND / 60;
        let max_minute = MAX_VALID_SECOND / 60;
        f(&format!("{min_minute}m"), min_minute * MINUTE);
        f(&format!("{max_minute}m"), max_minute * MINUTE);

        let min_hour = min_minute / 60;
        let max_hour = max_minute / 60;
        f(&format!("{min_hour}h"), min_hour * HOUR);
        f(&format!("{max_hour}h"), max_hour * HOUR);

        let min_day = min_hour / 24;
        let max_day = max_hour / 24;
        f(&format!("{min_day}d"), min_day * 24 * HOUR);
        f(&format!("{max_day}d"), max_day * 24 * HOUR);

        let min_week = min_day / 7;
        let max_week = max_day / 7;
        f(&format!("{min_week}w"), min_week * 7 * 24 * HOUR);
        f(&format!("{max_week}w"), max_week * 7 * 24 * HOUR);

        let min_year = min_day / 365;
        let max_year = max_day / 365;
        f(&format!("{min_year}y"), min_year * 365 * 24 * HOUR);
        f(&format!("{max_year}y"), max_year * 365 * 24 * HOUR);
    }

    #[test]
    fn parse_duration_outside_limits() {
        let f = |s: String| assert!(super::parse_duration(&s).is_err(), "parse_duration({s:?}) must fail");

        f(format!("{}ms", MIN_VALID_MILLI - 1));
        f(format!("{}ms", MAX_VALID_MILLI + 1));

        f(format!("{}s", MIN_VALID_SECOND - 1));
        f(format!("{}s", MAX_VALID_SECOND + 1));

        let min_minute = MIN_VALID_SECOND / 60 - 1;
        f(format!("{min_minute}m"));
        let max_minute = MAX_VALID_SECOND / 60 + 1;
        f(format!("{max_minute}m"));

        let min_hour = min_minute / 60 - 1;
        f(format!("{min_hour}h"));
        let max_hour = max_minute / 60 + 2;
        f(format!("{max_hour}h"));

        let min_day = min_hour / 24 - 1;
        f(format!("{min_day}d"));
        let max_day = max_hour / 24 + 1;
        f(format!("{max_day}d"));

        let min_week = min_day / 7 - 1;
        f(format!("{min_week}w"));
        let max_week = max_day / 7 + 1;
        f(format!("{max_week}w"));

        let min_year = min_day / 365 - 1;
        f(format!("{min_year}y"));
        let max_year = max_day / 365 + 1;
        f(format!("{max_year}y"));
    }
}
