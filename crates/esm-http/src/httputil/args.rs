use anyhow::{Result, anyhow, bail};
use esm_util::timeutil;

use crate::httpserver::Request;
use crate::url::Url;

/// Checks whether `url_str` is a valid URL.
pub fn check_url(url_str: &str) -> Result<()> {
    if url_str.is_empty() {
        bail!("url cannot be empty");
    }
    Url::parse(url_str).map_err(|e| anyhow!("failed to parse url {:?}: {e}", esm_runtime::redact::url(url_str)))?;
    Ok(())
}

/// The integer argument `arg_key`; 0 if it is missing.
pub fn get_int(r: &mut Request, arg_key: &str) -> Result<i64> {
    let value = r.form_value(arg_key);
    if value.is_empty() {
        return Ok(0);
    }
    value.parse().map_err(|e: std::num::ParseIntError| {
        use std::num::IntErrorKind::{NegOverflow, PosOverflow};
        let why = if matches!(e.kind(), PosOverflow | NegOverflow) { "value out of range" } else { "invalid syntax" };
        anyhow!("cannot parse integer {arg_key:?}={value:?}: strconv.Atoi: parsing {value:?}: {why}")
    })
}

/// The boolean argument `arg_key`; anything but an empty or negative value is true.
pub fn get_bool(r: &mut Request, arg_key: &str) -> bool {
    !matches!(r.form_value(arg_key).to_lowercase().as_str(), "" | "0" | "f" | "false" | "no")
}

/// The query argument `arg_key`, else the header `header_key`.
/// The body isn't read, since it may hold data for the caller.
pub fn get_query_arg_or_header(r: &Request, arg_key: &str, header_key: &str) -> String {
    let query = r.query();
    let value = query.get(arg_key);
    if value.is_empty() { r.header(header_key).to_owned() } else { value.to_owned() }
}

/// Like [`get_query_arg_or_header`], split at commas.
pub fn get_query_arg_or_header_array(r: &Request, arg_key: &str, header_key: &str) -> Vec<String> {
    let value = get_query_arg_or_header(r, arg_key, header_key);
    if value.is_empty() {
        return Vec::new();
    }
    value.split(',').map(str::to_owned).collect()
}

const MAX_DURATION_MSECS: i64 = 100 * 365 * 24 * 3600 * 1000;

/// The duration argument `arg_key` in milliseconds.
pub fn get_duration(r: &mut Request, arg_key: &str, default_value: i64) -> Result<i64> {
    let value = r.form_value(arg_key);
    // Grafana may send "undefined".
    if value.is_empty() || value == "undefined" {
        return Ok(default_value);
    }
    let secs = match value.parse::<f64>() {
        Ok(secs) => secs,
        Err(_) => {
            let nanos =
                timeutil::parse_duration(value).map_err(|e| anyhow!("cannot parse {arg_key:?}={value:?}: {e:#}"))?;
            nanos as f64 / 1e9
        }
    };
    let msecs = (secs * 1e3) as i64;
    if msecs <= 0 || msecs > MAX_DURATION_MSECS {
        bail!("{arg_key}={msecs}ms is out of allowed range [1ms ... {MAX_DURATION_MSECS}ms]");
    }
    Ok(msecs)
}

// Prometheus' minTime and maxTime, see https://github.com/prometheus/client_golang/issues/614
const PROMETHEUS_MIN_TIME: &str = "-292273086-05-16T16:47:06Z";
const PROMETHEUS_MAX_TIME: &str = "292277025-08-18T07:12:54.999999999Z";
/// The storage doesn't support negative timestamps.
const MIN_TIME_MSECS: i64 = 0;
/// Larger values would overflow as nanoseconds.
const MAX_TIME_MSECS: i64 = i64::MAX / 1_000_000;

/// The time argument `arg_key` in milliseconds; `default_ms` rounded to seconds if it is missing,
/// so that the queries of a Grafana dashboard stay aligned.
pub fn get_time(r: &mut Request, arg_key: &str, default_ms: i64) -> Result<i64> {
    let value = r.form_value(arg_key);
    match value {
        "" => Ok(default_ms - default_ms % 1000),
        PROMETHEUS_MIN_TIME => Ok(MIN_TIME_MSECS),
        PROMETHEUS_MAX_TIME => Ok(MAX_TIME_MSECS),
        _ => {
            let msecs =
                timeutil::parse_time_msec(value).map_err(|e| anyhow!("cannot parse {arg_key}={value}: {e:#}"))?;
            Ok(msecs.clamp(MIN_TIME_MSECS, MAX_TIME_MSECS))
        }
    }
}

#[cfg(test)]
mod tests;
