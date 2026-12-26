//! Holt-Winters forecasting and linear regression.

use std::collections::HashMap;
use std::sync::Arc;

use anyhow::{Result, bail};

use super::{check_args_expecting, expr_of};
use crate::graphite::args::{eval_series_list, get_optional_arg, get_optional_number, get_optional_string};
use crate::graphite::names::Tags;
use crate::graphite::series::{EvalConfig, Series, go_int};
use crate::graphite::source::{
    NextSeries, fetch_normalized_series, filter_series, for_each_series, multi_series, peek_step,
};
use crate::graphite::time::{parse_interval, parse_time};
use crate::graphiteql::{ArgExpr, Expr, FuncExpr};

/// The predictions and deviations for every value of the series.
fn analysis(s: &Series, seasonality: i64) -> Result<(Vec<f64>, Vec<f64>)> {
    const ALPHA: f64 = 0.1;
    const GAMMA: f64 = ALPHA;
    const BETA: f64 = 0.0035;

    let Some(season_length) = seasonality.checked_div(s.step) else { bail!("BUG: the step of the series is zero") };
    let n = s.values.len();
    let mut intercepts = Vec::with_capacity(n);
    let mut slopes = Vec::with_capacity(n);
    let mut seasonals: Vec<f64> = Vec::with_capacity(n);
    let mut predictions = Vec::with_capacity(n);
    let mut deviations: Vec<f64> = Vec::with_capacity(n);
    // The value one season before `i`, or zero.
    let last_season = |values: &[f64], i: usize| {
        let j = usize::try_from((i as i64).saturating_sub(season_length)).ok();
        j.and_then(|j| values.get(j)).copied().unwrap_or(0.0)
    };
    let mut next_prediction = f64::NAN;
    for (i, &v) in s.values.iter().enumerate() {
        if v.is_nan() {
            intercepts.push(0.0);
            slopes.push(0.0);
            seasonals.push(0.0);
            predictions.push(next_prediction);
            deviations.push(0.0);
            next_prediction = f64::NAN;
            continue;
        }
        let (last_intercept, last_slope, prediction) = match intercepts.last().zip(slopes.last()) {
            None => (v, 0.0, v),
            Some((&intercept, &slope)) => {
                let intercept: f64 = if f64::is_nan(intercept) { v } else { intercept };
                (intercept, slope, next_prediction)
            }
        };
        let last_seasonal = last_season(&seasonals, i);
        let next_last_seasonal = last_season(&seasonals, i + 1);
        let last_deviation = last_season(&deviations, i);
        let intercept = ALPHA * (v - last_seasonal) + (1.0 - ALPHA) * (last_intercept + last_slope);
        let slope = BETA * (intercept - last_intercept) + (1.0 - BETA) * last_slope;
        let seasonal = GAMMA * (v - intercept) + (1.0 - GAMMA) * last_seasonal;
        next_prediction = intercept + slope + next_last_seasonal;
        let predicted = if prediction.is_nan() { 0.0 } else { prediction };
        let deviation = GAMMA * (v - predicted).abs() + (1.0 - GAMMA) * last_deviation;
        intercepts.push(intercept);
        slopes.push(slope);
        seasonals.push(seasonal);
        predictions.push(prediction);
        deviations.push(deviation);
    }
    Ok((predictions, deviations))
}

/// The series of the range extended by the bootstrap interval, and what it takes to cut it
/// off again.
struct Bootstrap {
    ec: EvalConfig,
    next: NextSeries,
    step: i64,
    trim: usize,
}

fn bootstrap(ec: &EvalConfig, args: &[ArgExpr], bootstrap_ms: i64) -> Result<Bootstrap> {
    let mut extended = ec.clone();
    extended.start_time = extended.start_time.wrapping_sub(bootstrap_ms);
    let mut next = eval_series_list(&extended, args, "seriesList", 0)?;
    let step = peek_step(&mut next, ec.storage_step)?;
    let trim = extended.points_len(step)?.saturating_sub(ec.points_len(step)?);
    Ok(Bootstrap { ec: extended, next, step, trim })
}

fn tail<T: Clone>(v: &[T], from: usize) -> Vec<T> {
    v.get(from..).unwrap_or_default().to_vec()
}

fn confidence_band_series(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<Vec<Series>> {
    let delta = get_optional_number(&fe.args, "delta", 1, 3.0)?;
    let bootstrap_ms = parse_interval(&get_optional_string(&fe.args, "bootstrapInterval", 2, "7d")?)?;
    let seasonality = parse_interval(&get_optional_string(&fe.args, "seasonality", 3, "1d")?)?;
    let b = bootstrap(ec, &fe.args, bootstrap_ms)?;
    let expr = expr_of(fe);
    let mut result = Vec::new();
    for_each_series(b.next, |mut s| {
        s.consolidate(&b.ec, b.step)?;
        let (predictions, deviations) = analysis(&s, seasonality)?;
        let forecast = tail(&predictions, b.trim);
        let deviation = tail(&deviations, b.trim);
        for (tag, sign) in [("holtWintersConfidenceUpper", 1.0), ("holtWintersConfidenceLower", -1.0)] {
            let values = forecast
                .iter()
                .zip(&deviation)
                .map(|(&f, &d)| if f.is_nan() || d.is_nan() { f64::NAN } else { f + sign * (delta * d) })
                .collect();
            let name = format!("{tag}({})", s.name);
            let mut band = Series::new(name, expr.clone(), tail(&s.timestamps, b.trim), values, b.step);
            band.tags = Tags::from([(tag.to_owned(), "1".to_owned()), ("name".to_owned(), s.name.clone())]);
            result.push(band);
        }
        Ok(())
    })?;
    Ok(result)
}

pub(super) fn confidence_bands(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    check_args_expecting(fe, 1, 4, "from 1 to 4 args")?;
    Ok(multi_series(confidence_band_series(ec, fe)?))
}

pub(super) fn confidence_area(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    check_args_expecting(fe, 1, 4, "from 1 to 4 args")?;
    let mut bands = confidence_band_series(ec, fe)?;
    if bands.len() != 2 {
        bail!("expecting exactly two series; got more series");
    }
    for s in &mut bands {
        s.name = format!("areaBetween({})", s.name);
        s.tag("areaBetween", "1");
    }
    Ok(multi_series(bands))
}

pub(super) fn aberration(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    check_args_expecting(fe, 1, 4, "from 1 to 4 args")?;
    let bands: HashMap<String, Vec<f64>> =
        confidence_band_series(ec, fe)?.into_iter().map(|s| (s.name, s.values)).collect();
    let mut next = eval_series_list(ec, &fe.args, "seriesList", 0)?;
    let step = peek_step(&mut next, ec.storage_step)?;
    let expr = expr_of(fe);
    let ec = ec.clone();
    Ok(filter_series(next, move |s| {
        s.consolidate(&ec, step)?;
        let band = |tag: &str| bands.get(&format!("{tag}({})", s.name)).map_or(&[][..], Vec::as_slice);
        let lower = band("holtWintersConfidenceLower");
        let upper = band("holtWintersConfidenceUpper");
        if s.values.len() != lower.len() || s.values.len() != upper.len() {
            bail!(
                "bug, len mismatch for series: {} and upperBand values: {} or lowerBand values: {}",
                s.values.len(),
                upper.len(),
                lower.len()
            );
        }
        for (i, v) in s.values.iter_mut().enumerate() {
            *v = if *v > upper[i] {
                *v - upper[i]
            } else if *v < lower[i] {
                *v - lower[i]
            } else {
                // NaN values and bounds compare as false.
                0.0
            };
        }
        s.tag("holtWintersAberration", "1");
        s.rename(&expr, format!("holtWintersAberration({})", s.name));
        Ok(true)
    }))
}

pub(super) fn forecast(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    check_args_expecting(fe, 1, 3, "from 1 to 3 args")?;
    let bootstrap_ms = parse_interval(&get_optional_string(&fe.args, "bootstrapInterval", 1, "7d")?)?;
    let seasonality = parse_interval(&get_optional_string(&fe.args, "seasonality", 2, "1d")?)?;
    let b = bootstrap(ec, &fe.args, bootstrap_ms)?;
    let (extended, step, trim) = (b.ec, b.step, b.trim);
    let expr = expr_of(fe);
    Ok(filter_series(b.next, move |s| {
        s.consolidate(&extended, step)?;
        let (predictions, _) = analysis(s, seasonality)?;
        s.tag("holtWintersForecast", "1");
        s.values = tail(&predictions, trim);
        s.timestamps = tail(&s.timestamps, trim);
        let name = format!("holtWintersForecast({})", s.name);
        s.tag("name", name.clone());
        s.rename(&expr, name);
        Ok(true)
    }))
}

fn time_from_arg(origin: i64, current: i64, arg: Option<&ArgExpr>) -> Result<i64> {
    Ok(match arg.map(|a| &a.expr) {
        Some(Expr::String(s)) => parse_time(current, s)?,
        Some(Expr::Number(n)) => go_int(n * 1e3),
        _ => origin,
    })
}

pub(super) fn linear_regression(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    check_args_expecting(fe, 1, 3, "from 1 to 3 args")?;
    let next = eval_series_list(ec, &fe.args, "seriesList", 0)?;
    let (series, _) = fetch_normalized_series(ec, next)?;
    let start_source = get_optional_arg(&fe.args, "startSourceAt", 1);
    let end_source = get_optional_arg(&fe.args, "endSourceAt", 2);
    if start_source.is_none() && end_source.is_none() {
        // Fast path: the series have the same time range.
        return regression(ec, fe, series, None);
    }
    let mut source = ec.clone();
    source.start_time = time_from_arg(source.start_time, source.current_time, start_source)?;
    source.end_time = time_from_arg(source.end_time, source.current_time, end_source)?;
    let next = eval_series_list(&source, &fe.args, "seriesList", 0)?;
    let (sources, _) = fetch_normalized_series(&source, next)?;
    regression(&source, fe, series, Some(sources))
}

/// Replaces every series by the line fitted to the corresponding source series.
fn regression(
    ec: &EvalConfig,
    fe: &Arc<FuncExpr>,
    series: Vec<Series>,
    sources: Option<Vec<Series>>,
) -> Result<NextSeries> {
    if let Some(sources) = &sources
        && sources.len() < series.len()
    {
        bail!("unexpected number of source series; got {}; want {}", sources.len(), series.len());
    }
    let (start, end) = (ec.start_time / 1000, ec.end_time / 1000);
    let expr = expr_of(fe);
    let mut result = Vec::new();
    for (i, mut s) in series.into_iter().enumerate() {
        s.tag("linearRegressions", format!("{start}, {end}"));
        s.tag("name", s.name.clone());
        s.rename(&expr, format!("linearRegression({}, {start}, {end})", s.name));
        let source = sources.as_ref().map_or(&s, |sources| &sources[i]);
        let Some((factor, offset)) = fit(source, s.step as f64) else { continue };
        let (first, step) = (s.timestamps.first().copied().unwrap_or(0), s.step);
        for (j, v) in s.values.iter_mut().enumerate() {
            *v = offset + (first.wrapping_add((j as i64).wrapping_mul(step)) as f64) * factor;
        }
        result.push(s);
    }
    Ok(multi_series(result))
}

/// The factor and offset of the least squares line through the series.
fn fit(s: &Series, step: f64) -> Option<(f64, f64)> {
    if step == 0.0 {
        return None;
    }
    let (mut sum_i, mut sum_ii) = (0i64, 0i64);
    let (mut sum_v, mut sum_iv) = (0.0, 0.0);
    for (i, &v) in s.values.iter().enumerate().filter(|(_, v)| !v.is_nan()) {
        let i = i as i64;
        sum_i = sum_i.wrapping_add(i);
        sum_ii = sum_ii.wrapping_add(i.wrapping_mul(i));
        sum_iv += i as f64 * v;
        sum_v += v;
    }
    let len = s.values.len() as i64;
    let denominator = len.wrapping_mul(sum_ii).wrapping_sub(sum_i.wrapping_mul(sum_i)) as f64;
    if denominator == 0.0 {
        return None;
    }
    let factor = (len as f64 * sum_iv - sum_i as f64 * sum_v) / denominator / step;
    let first = *s.timestamps.first()?;
    let offset = (sum_ii as f64 * sum_v - sum_iv * sum_i as f64) / denominator - factor * first as f64;
    Some((factor, offset))
}
