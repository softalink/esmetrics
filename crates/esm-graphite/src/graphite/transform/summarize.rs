//! `summarize`, `smartSummarize` and `hitcount`.

use std::sync::Arc;

use anyhow::{Result, bail};
use esm_runtime::gofmt;

use super::{check_args, expr_of};
use crate::graphite::aggr::get_aggr_func;
use crate::graphite::args::{eval_series_list, get_optional_bool, get_optional_string, get_string};
use crate::graphite::series::{EvalConfig, points_len};
use crate::graphite::source::{NextSeries, filter_series, map_series};
use crate::graphite::time::{Civil, Location, MSECS_PER_DAY, parse_interval};
use crate::graphiteql::{FuncExpr, quote_string};

fn positive_interval(s: &str, context: Option<&'static str>) -> Result<i64> {
    let interval = match (parse_interval(s), context) {
        (Err(e), Some(context)) => return Err(e.context(context)),
        (interval, _) => interval?,
    };
    if interval <= 0 {
        bail!("interval must be positive; got {interval}ms");
    }
    Ok(interval)
}

pub(super) fn summarize_func(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    check_args(fe, 2, 4, "from 2 to 4")?;
    let interval_str = get_string(&fe.args, "intervalString", 1)?;
    let interval = positive_interval(&interval_str, Some("cannot parse intervalString"))?;
    let func_name = get_optional_string(&fe.args, "func", 2, "sum")?;
    let func = get_aggr_func(&func_name)?;
    let align_to_from = get_optional_bool(&fe.args, "alignToFrom", 3, false)?;
    let mut shifted = ec.clone();
    if !align_to_from {
        shifted.start_time = shifted.start_time.wrapping_sub(shifted.start_time % interval);
        shifted.end_time = shifted.end_time.saturating_add(interval - shifted.end_time % interval);
    }
    let next = eval_series_list(&shifted, &fe.args, "seriesList", 0)?;
    let expr = expr_of(fe);
    Ok(filter_series(next, move |s| {
        s.summarize(func, shifted.start_time, shifted.end_time, interval, s.x_files_factor)?;
        s.tag("summarize", &*interval_str);
        s.tag("summarizeFunction", &*func_name);
        let suffix = if align_to_from { ",true" } else { "" };
        let name =
            format!("summarize({},{},{}{suffix})", s.name, quote_string(&interval_str), quote_string(&func_name));
        s.rename(&expr, name);
        Ok(true)
    }))
}

pub(super) fn smart_summarize(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    check_args(fe, 2, 4, "from 2 to 4")?;
    let interval_str = get_string(&fe.args, "intervalString", 1)?;
    let interval = positive_interval(&interval_str, Some("cannot parse intervalString"))?;
    let func_name = get_optional_string(&fe.args, "func", 2, "sum")?;
    let func = get_aggr_func(&func_name)?;
    let align_to = get_optional_string(&fe.args, "alignTo", 3, "")?;
    let mut shifted = ec.clone();
    if !align_to.is_empty() {
        shifted.start_time = align_time_unit(shifted.start_time, &align_to, ec.location)?;
    }
    let next = eval_series_list(&shifted, &fe.args, "seriesList", 0)?;
    let expr = expr_of(fe);
    Ok(filter_series(next, move |s| {
        s.summarize(func, shifted.start_time, shifted.end_time, interval, s.x_files_factor)?;
        s.tag("smartSummarize", &*interval_str);
        s.tag("smartSummarizeFunction", &*func_name);
        let name = format!("smartSummarize({},{},{})", s.name, quote_string(&interval_str), quote_string(&func_name));
        s.rename(&expr, name);
        Ok(true)
    }))
}

fn align_time_unit(start_time: i64, unit: &str, location: Location) -> Result<i64> {
    let mut c = location.civil(start_time);
    let has = |p: &str| unit.starts_with(p);
    let midnight = |c: Civil| Civil { hour: 0, minute: 0, second: 0, millis: 0, ..c };
    if has("ms") {
    } else if has("s") {
        c.millis = 0;
    } else if has("min") {
        (c.second, c.millis) = (0, 0);
    } else if has("h") {
        (c.minute, c.second, c.millis) = (0, 0, 0);
    } else if has("d") {
        c = midnight(c);
    } else if has("w") {
        // The week day to align to.
        let align_to = match unit.bytes().last() {
            Some(d @ b'0'..=b'9') => i64::from(d - b'0'),
            _ => 1,
        };
        let mut days = c.weekday - align_to;
        if days < 0 {
            days += 7;
        }
        return Ok(location.date(&midnight(c)) - days * MSECS_PER_DAY);
    } else if has("mon") {
        // Go passes day 0, which is the last day of the previous month.
        c = Civil { day: 0, ..midnight(c) };
    } else if has("y") {
        c = Civil { month: 0, day: 0, ..midnight(c) };
    } else {
        bail!("unsupported interval {}", gofmt::quote(unit));
    }
    Ok(location.date(&c))
}

pub(super) fn hitcount(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    check_args(fe, 2, 3, "2 or 3")?;
    let interval_str = get_string(&fe.args, "intervalString", 1)?;
    let interval = positive_interval(&interval_str, None)?;
    let align_to_interval = get_optional_bool(&fe.args, "alignToInterval", 2, false)?;
    let mut shifted = ec.clone();
    if align_to_interval {
        let mut c = ec.location.civil(shifted.start_time);
        let unit = [MSECS_PER_DAY, 3600 * 1000, 60 * 1000].into_iter().find(|&u| interval >= u);
        if let Some(unit) = unit {
            (c.second, c.millis) = (0, 0);
            if unit >= 3600 * 1000 {
                c.minute = 0;
            }
            if unit >= MSECS_PER_DAY {
                c.hour = 0;
            }
        }
        shifted.start_time = ec.location.date(&c);
    }
    let next = eval_series_list(&shifted, &fe.args, "seriesList", 0)?;
    let (start, end) = (shifted.start_time, shifted.end_time);
    // Checks the number of points.
    points_len(start, end, interval)?;
    let expr = expr_of(fe);
    Ok(map_series(next, move |s| {
        let len = s.timestamps.len().min(s.values.len());
        let mut timestamps = Vec::new();
        let mut values = Vec::new();
        let mut ts = start;
        let mut i = 0;
        let mut prev = 0.0;
        while ts < end {
            let mut ts_prev = ts;
            let mut count = 0.0;
            if i < len && !f64::is_nan(prev) {
                count = prev * (s.timestamps[i] - ts_prev) as f64 / 1000.0;
            }
            let ts_end = ts.saturating_add(interval);
            while i < len {
                let curr = s.timestamps[i];
                if curr >= ts_end {
                    break;
                }
                let v = s.values[i];
                if !v.is_nan() {
                    count += v * ((curr - ts_prev) as f64 / 1000.0);
                }
                ts_prev = curr;
                prev = v;
                i += 1;
            }
            values.push(if count == 0.0 { f64::NAN } else { count });
            timestamps.push(ts);
            ts = ts_end;
        }
        s.timestamps = timestamps;
        s.values = values;
        s.tag("hitcount", &*interval_str);
        let suffix = if align_to_interval { ",true" } else { "" };
        s.rename(&expr, format!("hitcount({},{}{suffix})", s.name, quote_string(&interval_str)));
    }))
}
