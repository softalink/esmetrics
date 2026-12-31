//! Transform functions (`transform.go`).

mod histogram;
mod label;
mod misc;
mod range;
mod sort;
mod values;

pub(crate) use histogram::vmrange_buckets_to_le;
pub(crate) use misc::absent_timeseries;
pub(crate) use range::skip_trailing_nans;

use anyhow::{Result, bail};
use metricsql::FuncExpr;

use crate::gocompat::math::float_to_int;
use crate::promql::eval_config::EvalConfig;
use crate::promql::timeseries::Timeseries;

/// The evaluated args of a transform function.
pub struct TransformFuncArg<'a> {
    pub ec: &'a EvalConfig,
    pub fe: &'a FuncExpr,
    pub args: Vec<Vec<Timeseries>>,
}

pub type TransformFunc = fn(&mut TransformFuncArg) -> Result<Vec<Timeseries>>;

/// Functions which don't change the physical meaning of the series, so they keep the metric name.
const KEEP_METRIC_NAME: &[&str] = &[
    "ceil",
    "clamp",
    "clamp_max",
    "clamp_min",
    "floor",
    "interpolate",
    "keep_last_value",
    "keep_next_value",
    "range_avg",
    "range_first",
    "range_last",
    "range_linear_regression",
    "range_max",
    "range_min",
    "range_normalize",
    "range_quantile",
    "range_stdvar",
    "range_sddev",
    "round",
    "running_avg",
    "running_max",
    "running_min",
    "smooth_exponential",
];

/// Returns the transform function with the given name. The empty name is a synonym of `union`.
pub fn get_transform_func(name: &str) -> Option<TransformFunc> {
    use crate::gocompat::math as m;
    use histogram::*;
    use label::*;
    use misc::*;
    use range::*;
    use sort::*;
    use values::*;
    let f: TransformFunc = match name.to_lowercase().as_str() {
        "" | "union" => transform_union,
        "abs" => |tfa| one_arg(tfa, f64::abs),
        "absent" => transform_absent,
        "acos" => |tfa| one_arg(tfa, m::acos),
        "acosh" => |tfa| one_arg(tfa, m::acosh),
        "asin" => |tfa| one_arg(tfa, m::asin),
        "asinh" => |tfa| one_arg(tfa, m::asinh),
        "atan" => |tfa| one_arg(tfa, m::atan),
        "atanh" => |tfa| one_arg(tfa, m::atanh),
        "bitmap_and" => |tfa| bitmap(tfa, |a, b| a & b),
        "bitmap_or" => |tfa| bitmap(tfa, |a, b| a | b),
        "bitmap_xor" => |tfa| bitmap(tfa, |a, b| a ^ b),
        "buckets_limit" => transform_buckets_limit,
        "ceil" => |tfa| one_arg(tfa, f64::ceil),
        "clamp" => transform_clamp,
        "clamp_max" => transform_clamp_max,
        "clamp_min" => transform_clamp_min,
        "cos" => |tfa| one_arg(tfa, m::cos),
        "cosh" => |tfa| one_arg(tfa, m::cosh),
        "day_of_month" => |tfa| date_time(tfa, |t| i64::from(t.day)),
        "day_of_week" => |tfa| date_time(tfa, |t| i64::from(t.weekday)),
        "day_of_year" => |tfa| date_time(tfa, |t| i64::from(t.year_day)),
        "days_in_month" => |tfa| date_time(tfa, days_in_month),
        "deg" => |tfa| one_arg(tfa, |v| v * 180.0 / std::f64::consts::PI),
        "drop_common_labels" => transform_drop_common_labels,
        "drop_empty_series" => transform_drop_empty_series,
        "end" => |tfa| zero_args(tfa, |ec| ec.end as f64 / 1e3),
        "exp" => |tfa| one_arg(tfa, m::exp),
        "floor" => |tfa| one_arg(tfa, f64::floor),
        "histogram_avg" => transform_histogram_avg,
        "histogram_fraction" => transform_histogram_fraction,
        "histogram_quantile" => transform_histogram_quantile,
        "histogram_quantiles" => transform_histogram_quantiles,
        "histogram_share" => transform_histogram_share,
        "histogram_stddev" => transform_histogram_stddev,
        "histogram_stdvar" => transform_histogram_stdvar,
        "hour" => |tfa| date_time(tfa, |t| i64::from(t.hour)),
        "interpolate" => transform_interpolate,
        "keep_last_value" => transform_keep_last_value,
        "keep_next_value" => transform_keep_next_value,
        "label_copy" => |tfa| label_copy_ext(tfa, false),
        "label_del" => transform_label_del,
        "label_graphite_group" => transform_label_graphite_group,
        "label_join" => transform_label_join,
        "label_keep" => transform_label_keep,
        "label_lowercase" => |tfa| label_value_func(tfa, crate::gocompat::strconv::to_lower),
        "label_map" => transform_label_map,
        "label_match" => |tfa| label_match(tfa, true),
        "label_mismatch" => |tfa| label_match(tfa, false),
        "label_move" => |tfa| label_copy_ext(tfa, true),
        "label_replace" => transform_label_replace,
        "label_set" => transform_label_set,
        "label_transform" => transform_label_transform,
        "label_uppercase" => |tfa| label_value_func(tfa, crate::gocompat::strconv::to_upper),
        "label_value" => transform_label_value,
        "limit_offset" => transform_limit_offset,
        "labels_equal" => transform_labels_equal,
        "ln" => |tfa| one_arg(tfa, m::ln),
        "log2" => |tfa| one_arg(tfa, m::log2),
        "log10" => |tfa| one_arg(tfa, m::log10),
        "minute" => |tfa| date_time(tfa, |t| i64::from(t.minute)),
        "month" => |tfa| date_time(tfa, |t| i64::from(t.month)),
        "now" => |tfa| zero_args(tfa, |_| esm_runtime::clock::now_nanos() as f64 / 1e9),
        "pi" => |tfa| zero_args(tfa, |_| std::f64::consts::PI),
        "prometheus_buckets" => transform_prometheus_buckets,
        "rad" => |tfa| one_arg(tfa, |v| v * std::f64::consts::PI / 180.0),
        "rand" => |tfa| transform_rand(tfa, crate::gocompat::rand::Rand::float64),
        "rand_exponential" => |tfa| transform_rand(tfa, crate::gocompat::rand::Rand::exp_float64),
        "rand_normal" => |tfa| transform_rand(tfa, crate::gocompat::rand::Rand::norm_float64),
        "range_avg" => |tfa| transform_range(tfa, running_avg),
        "range_first" => transform_range_first,
        "range_last" => transform_range_last,
        "range_linear_regression" => transform_range_linear_regression,
        "range_mad" => transform_range_mad,
        "range_max" => |tfa| transform_range(tfa, running_max),
        "range_min" => |tfa| transform_range(tfa, running_min),
        "range_normalize" => transform_range_normalize,
        "range_quantile" => transform_range_quantile,
        "range_stddev" => transform_range_stddev,
        "range_stdvar" => transform_range_stdvar,
        "range_sum" => |tfa| transform_range(tfa, running_sum),
        "range_trim_outliers" => transform_range_trim_outliers,
        "range_trim_spikes" => transform_range_trim_spikes,
        "range_trim_zscore" => transform_range_trim_zscore,
        "range_zscore" => transform_range_zscore,
        "remove_resets" => transform_remove_resets,
        "round" => transform_round,
        "running_avg" => |tfa| transform_running(tfa, running_avg),
        "running_max" => |tfa| transform_running(tfa, running_max),
        "running_min" => |tfa| transform_running(tfa, running_min),
        "running_sum" => |tfa| transform_running(tfa, running_sum),
        "scalar" => transform_scalar,
        "sgn" => transform_sgn,
        "sin" => |tfa| one_arg(tfa, m::sin),
        "sinh" => |tfa| one_arg(tfa, m::sinh),
        "smooth_exponential" => transform_smooth_exponential,
        "sort" => |tfa| transform_sort(tfa, false),
        "sort_by_label" => |tfa| sort_by_label(tfa, false),
        "sort_by_label_desc" => |tfa| sort_by_label(tfa, true),
        "sort_by_label_numeric" => |tfa| numeric_sort(tfa, false),
        "sort_by_label_numeric_desc" => |tfa| numeric_sort(tfa, true),
        "sort_desc" => |tfa| transform_sort(tfa, true),
        "sqrt" => |tfa| one_arg(tfa, f64::sqrt),
        "start" => |tfa| zero_args(tfa, |ec| ec.start as f64 / 1e3),
        "step" => |tfa| zero_args(tfa, |ec| ec.step as f64 / 1e3),
        "tan" => |tfa| one_arg(tfa, m::tan),
        "tanh" => |tfa| one_arg(tfa, m::tanh),
        "time" => transform_time,
        // "timestamp" is a rollup function.
        "timezone_offset" => transform_timezone_offset,
        "vector" => transform_vector,
        "year" => |tfa| date_time(tfa, |t| t.year),
        _ => return None,
    };
    Some(f)
}

/// Applies `tf` to the values of every series, dropping metric names if the function changes
/// the meaning of the values.
fn do_transform_values(
    mut arg: Vec<Timeseries>,
    mut tf: impl FnMut(&mut [f64]),
    fe: &FuncExpr,
) -> Result<Vec<Timeseries>> {
    let keep_metric_names = fe.keep_metric_names || KEEP_METRIC_NAME.contains(&fe.name.to_lowercase().as_str());
    for ts in &mut arg {
        if !keep_metric_names {
            ts.metric_name.reset_metric_group();
        }
        tf(&mut ts.values);
    }
    Ok(arg)
}

pub(crate) fn expect_args_num(args: &[Vec<Timeseries>], expected: usize) -> Result<()> {
    if args.len() != expected {
        bail!("unexpected number of args; got {}; want {expected}", args.len());
    }
    Ok(())
}

/// Returns the values of a scalar arg.
pub(crate) fn get_scalar(tss: &[Timeseries], arg_num: usize) -> Result<&[f64]> {
    if tss.len() != 1 {
        bail!("arg #{} must be a scalar", arg_num + 1);
    }
    Ok(&tss[0].values)
}

pub(crate) fn float_to_int_bounded(f: f64) -> i64 {
    if f > i64::MAX as f64 {
        return i64::MAX;
    }
    if f < i64::MIN as f64 {
        return i64::MIN;
    }
    float_to_int(f)
}

pub(crate) fn get_int_number(tss: &[Timeseries], arg_num: usize) -> Result<i64> {
    let v = get_scalar(tss, arg_num)?;
    Ok(v.first().map_or(0, |&v| float_to_int_bounded(v)))
}

/// Returns the value of a string arg, which is a single series with only NaN values.
pub(crate) fn get_string(tss: &[Timeseries], arg_num: usize) -> Result<&[u8]> {
    if tss.len() != 1 || !tss[0].values.iter().all(|v| v.is_nan()) {
        bail!("arg #{} must be a string", arg_num + 1);
    }
    Ok(&tss[0].metric_name.metric_group)
}

#[cfg(test)]
mod tests;
