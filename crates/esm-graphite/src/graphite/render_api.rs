//! Port of `render_api.go` and `render_response.qtpl`.
//!
//! See <https://graphite.readthedocs.io/en/stable/render_api.html>

use std::fmt::Write as _;
use std::io::Write as _;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use esm_http::httpserver::{Request, ResponseWriter};
use esm_promql::searchutil::{Deadline, get_extra_tag_filters};
use esm_runtime::{flag, gofmt};
use esm_util::stringsutil::append_json_string;

use super::aggr::AggrFunc;
use super::eval::exec_expr;
use super::metrics_api::{jsonp_arg, set_json_headers};
use super::request::Args;
use super::series::{EvalConfig, Series, go_int};
use super::source::{NextSeries, fetch_all_series, filter_series, map_series, series_group};
use super::storage::GraphiteStorage;
use super::time::{Location, parse_interval, parse_time};

flag!(STORAGE_STEP: Duration, "search.graphiteStorageStep", Duration::from_secs(10),
    "The interval between datapoints stored in the database. \
     It is used at Graphite Render API handler for normalizing the interval between datapoints in case it isn't normalized. \
     It can be overridden by sending 'storage_step' query arg to /render API or \
     by sending the desired interval via 'Storage-Step' http header during querying /render API");
flag!(MAX_POINTS_PER_SERIES: i64, "search.graphiteMaxPointsPerSeries", 1_000_000,
    "The maximum number of points per series Graphite render API can return");

super::request_duration!(RENDER_DURATION, "/render");

/// `strconv.ParseFloat`
fn parse_float(s: &str) -> Result<f64> {
    s.parse().map_err(|_| anyhow!("strconv.ParseFloat: parsing {}: invalid syntax", gofmt::quote(s)))
}

fn get_storage_step(r: &mut Request) -> Result<i64> {
    let mut s = r.form_value("storage_step").to_owned();
    if s.is_empty() {
        s = r.header("Storage-Step").to_owned();
    }
    if s.is_empty() {
        let step = STORAGE_STEP.get();
        let msecs = step.as_millis() as i64;
        if msecs <= 0 {
            bail!(
                "the `-search.graphiteStorageStep` command-line flag value must be positive; got {}",
                gofmt::format_duration(*step)
            );
        }
        return Ok(msecs);
    }
    let step = parse_interval(&s).with_context(|| format!("cannot parse datapoints interval {s}"))?;
    if step <= 0 {
        bail!("storage_step cannot be negative; got {s}");
    }
    Ok(step)
}

/// Rounds `ts` up to a multiple of `step`.
fn align(ts: i64, step: i64) -> i64 {
    let rem = ts % step;
    let ts = ts - rem;
    if rem > 0 { ts.saturating_add(step) } else { ts }
}

/// Handles `/render`.
pub fn render_handler(
    storage: &Arc<dyn GraphiteStorage>,
    deadline: &Deadline,
    start_nanos: i64,
    w: &mut ResponseWriter,
    r: &mut Request,
) -> Result<()> {
    let jsonp = jsonp_arg(r)?;
    let format = r.form_value("format");
    if format != "json" {
        bail!("unsupported format={}; supported values: json", gofmt::quote(format));
    }
    let mut x_files_factor = 0.0;
    let xff = r.form_value("xFilesFactor");
    if !xff.is_empty() {
        x_files_factor =
            parse_float(xff).with_context(|| format!("cannot parse xFilesFactor={}", gofmt::quote(xff)))?;
    }
    let now = start_nanos / 1_000_000;
    let from = r.form_value("from").to_owned();
    let mut from_time = now - 24 * 3600 * 1000;
    if !from.is_empty() {
        from_time = parse_time(now, &from).with_context(|| format!("cannot parse from={}", gofmt::quote(&from)))?;
    }
    let until = r.form_value("until").to_owned();
    let mut until_time = now;
    if !until.is_empty() {
        until_time = parse_time(now, &until).with_context(|| format!("cannot parse until={}", gofmt::quote(&until)))?;
    }
    let storage_step = get_storage_step(r)?;
    let from_time = align(from_time, storage_step);
    let until_time = align(until_time, storage_step);
    if until_time < from_time {
        bail!("from={from} cannot exceed until={until}");
    }
    let points = until_time.saturating_sub(from_time) / storage_step;
    let max_points = *MAX_POINTS_PER_SERIES.get();
    if points > max_points {
        bail!(
            "too many points per series must be returned on the given [from={from} ... until={until}] time range and the given storageStep={storage_step}: {points}; \
             either reduce the time range or increase -search.graphiteMaxPointsPerSeries={max_points}"
        );
    }
    let mut max_data_points = 0;
    let s = r.form_value("maxDataPoints");
    if !s.is_empty() {
        let n = parse_float(s).context("cannot parse maxDataPoints=0")?;
        if n <= 0.0 {
            bail!("maxDataPoints must be greater than 0; got {n:.6}");
        }
        max_data_points = go_int(n);
    }
    let args = Args::new(r);
    let etfs = Arc::new(get_extra_tag_filters(&args).context("cannot setup tag filters")?);

    let mut streams = Vec::new();
    for target in args.all("target") {
        let ec = EvalConfig {
            storage: Arc::clone(storage),
            deadline: deadline.clone(),
            start_time: from_time,
            end_time: until_time,
            storage_step,
            current_time: now,
            location: Location::Local,
            x_files_factor,
            etfs: Arc::clone(&etfs),
            original_query: target.as_str().into(),
            depth: 0,
        };
        let mut next =
            exec_expr(&ec, &target).with_context(|| format!("cannot eval target={}", gofmt::quote(&target)))?;
        if max_data_points > 0 {
            next = consolidate_to(next, ec, max_data_points);
        }
        streams.push(next);
    }
    let next = series_group(streams, None);
    set_json_headers(w, &jsonp);
    w.write_all(render_json_response(next, &jsonp).as_bytes())?;
    RENDER_DURATION.update_duration(start_nanos);
    Ok(())
}

/// Limits the series to `max_data_points` points.
fn consolidate_to(next: NextSeries, ec: EvalConfig, max_data_points: i64) -> NextSeries {
    let step = (ec.end_time - ec.start_time) / max_data_points;
    filter_series(next, move |s| {
        let func = s.consolidate_func.unwrap_or(AggrFunc::Avg);
        let x_files_factor = if s.x_files_factor <= 0.0 { ec.x_files_factor } else { s.x_files_factor };
        if s.values.len() as i64 > max_data_points {
            s.summarize(func, ec.start_time, ec.end_time, step, x_files_factor)?;
        }
        Ok(true)
    })
}

/// `RenderJSONResponse`
fn render_json_response(next: NextSeries, jsonp: &str) -> String {
    let mut dst = String::new();
    if !jsonp.is_empty() {
        dst.push_str(jsonp);
        dst.push('(');
    }
    let mut series = match fetch_all_series(map_series(next, |_| {})) {
        Ok(series) => series,
        Err(e) => {
            dst.push_str("{\"error\":");
            append_json_string(&mut dst, &format!("{e:#}"), true);
            dst.push('}');
            // Go doesn't close the `jsonp(` here, which is a syntax error for the client.
            if !jsonp.is_empty() {
                dst.push(')');
            }
            return dst;
        }
    };
    series.sort_by(|a, b| a.name.cmp(&b.name));
    dst.push('[');
    for (i, s) in series.iter().enumerate() {
        if i > 0 {
            dst.push(',');
        }
        append_series_json(&mut dst, s);
    }
    dst.push(']');
    if !jsonp.is_empty() {
        dst.push(')');
    }
    dst
}

fn append_series_json(dst: &mut String, s: &Series) {
    dst.push_str("{\"target\":");
    append_json_string(dst, &s.name, true);
    dst.push_str(",\"tags\":{");
    for (i, (k, v)) in s.tags.iter().enumerate() {
        if i > 0 {
            dst.push(',');
        }
        append_json_string(dst, k, true);
        dst.push(':');
        append_json_string(dst, v, true);
    }
    dst.push_str("},\"datapoints\":[");
    for (i, (v, ts)) in s.values.iter().zip(&s.timestamps).enumerate() {
        if i > 0 {
            dst.push(',');
        }
        // Writing to a String can't fail.
        let _ = if v.is_finite() { write!(dst, "[{v},{}]", ts / 1000) } else { write!(dst, "[null,{}]", ts / 1000) };
    }
    dst.push_str("]}");
}

#[cfg(test)]
mod tests;
