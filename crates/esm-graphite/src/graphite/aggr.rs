//! Port of `aggr.go`: aggregations over the points of a single series.

use std::cell::RefCell;

use anyhow::{Result, anyhow};
use esm_runtime::gofmt;
use esm_runtime::metrics::Fast;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum AggrFunc {
    Avg,
    AvgZero,
    Median,
    Sum,
    Min,
    Max,
    Diff,
    Pow,
    Stddev,
    Count,
    Range,
    Multiply,
    First,
    Last,
    Percentile(f64),
    /// `values[0] / values[1]`, for `divideSeriesLists`.
    Divide,
}

pub(crate) fn get_aggr_func(func_name: &str) -> Result<AggrFunc> {
    Ok(match func_name.strip_suffix("Series").unwrap_or(func_name) {
        "average" | "avg" => AggrFunc::Avg,
        "avg_zero" => AggrFunc::AvgZero,
        "median" => AggrFunc::Median,
        "sum" | "total" => AggrFunc::Sum,
        "min" => AggrFunc::Min,
        "max" => AggrFunc::Max,
        "diff" => AggrFunc::Diff,
        "pow" => AggrFunc::Pow,
        "stddev" => AggrFunc::Stddev,
        "count" => AggrFunc::Count,
        "range" | "rangeOf" => AggrFunc::Range,
        "multiply" => AggrFunc::Multiply,
        "first" => AggrFunc::First,
        "last" | "current" => AggrFunc::Last,
        _ => return Err(anyhow!("unsupported aggregate function {}", gofmt::quote(func_name))),
    })
}

fn not_nan(values: &[f64]) -> impl Iterator<Item = f64> + '_ {
    values.iter().copied().filter(|v| !v.is_nan())
}

/// Folds the non-NaN values, starting with the first of them; NaN if there are none.
fn fold(values: &[f64], f: impl Fn(f64, f64) -> f64) -> f64 {
    not_nan(values).reduce(f).unwrap_or(f64::NAN)
}

pub(crate) fn percentile(n: f64, values: &[f64]) -> f64 {
    thread_local!(static HISTOGRAM: RefCell<Fast> = RefCell::new(Fast::new()));
    HISTOGRAM.with_borrow_mut(|h| {
        h.reset();
        for v in not_nan(values) {
            h.update(v);
        }
        h.quantile(n / 100.0)
    })
}

impl AggrFunc {
    pub fn call(self, values: &[f64]) -> f64 {
        match self {
            AggrFunc::Avg => {
                let (sum, count) =
                    not_nan(values).fold((0.0, 0usize), |(s, c), v| (if c == 0 { v } else { s + v }, c + 1));
                if count == 0 { f64::NAN } else { sum / count as f64 }
            }
            AggrFunc::AvgZero => {
                if values.is_empty() {
                    return f64::NAN;
                }
                not_nan(values).fold(0.0, |s, v| s + v) / values.len() as f64
            }
            AggrFunc::Median => percentile(50.0, values),
            AggrFunc::Percentile(n) => percentile(n, values),
            AggrFunc::Sum => fold(values, |a, b| a + b),
            AggrFunc::Min => fold(values, |a, b| if b < a { b } else { a }),
            AggrFunc::Max => fold(values, |a, b| if b > a { b } else { a }),
            AggrFunc::Diff => {
                let mut it = not_nan(values);
                let Some(first) = it.next() else { return f64::NAN };
                first - it.fold(0.0, |s, v| s + v)
            }
            AggrFunc::Pow => fold(values, f64::powf),
            AggrFunc::Stddev => {
                let avg = AggrFunc::Avg.call(values);
                if avg.is_nan() {
                    return f64::NAN;
                }
                let (sum, count) = not_nan(values).fold((0.0, 0usize), |(s, c), v| (s + (avg - v) * (avg - v), c + 1));
                (sum / count as f64).sqrt()
            }
            AggrFunc::Count => not_nan(values).count() as f64,
            AggrFunc::Range => {
                let min = AggrFunc::Min.call(values);
                if min.is_nan() { f64::NAN } else { AggrFunc::Max.call(values) - min }
            }
            AggrFunc::Multiply => fold(values, |a, b| a * b),
            AggrFunc::First => not_nan(values).next().unwrap_or(f64::NAN),
            AggrFunc::Last => values.iter().rev().copied().find(|v| !v.is_nan()).unwrap_or(f64::NAN),
            AggrFunc::Divide => match values {
                [a, b, ..] => a / b,
                _ => f64::NAN,
            },
        }
    }

    /// Returns the aggregate if the share of non-NaN values is at least `x_files_factor`.
    pub fn apply(self, x_files_factor: f64, values: &[f64]) -> f64 {
        if AggrFunc::Count.call(values) >= values.len() as f64 * x_files_factor { self.call(values) } else { f64::NAN }
    }
}
