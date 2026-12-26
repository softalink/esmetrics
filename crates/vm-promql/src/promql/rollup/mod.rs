//! Rollup functions over raw samples (`rollup.go`).

mod config;
mod extrema;
mod factories;
mod funcs;
mod names;
mod timeseries_map;

pub use config::{MIN_STALENESS_INTERVAL, PreFunc, RollupConfig, get_rollup_configs, get_rollup_func};
pub use factories::{NewRollupFunc, RollupArg};
pub(crate) use funcs::{linear_regression, mad, stddev, stdvar};
pub use names::{ROLLUP_FUNCS_KEEP_METRIC_NAME, get_rollup_aggr_func_names, need_silence_interval};
pub use timeseries_map::TimeseriesMap;

use std::sync::Arc;

/// The arguments of a rollup function for a single output point.
pub struct RollupFuncArg<'a> {
    /// The value preceding `values` if it fits the staleness interval, NaN otherwise.
    pub prev_value: f64,
    pub prev_timestamp: i64,

    /// The samples in the window ending at `curr_timestamp`.
    pub values: &'a [f64],
    pub timestamps: &'a [i64],

    /// The real value preceding `values`, if it is within `lookback_delta` (or that isn't set).
    /// It helps `increase()`, `changes()` and similar functions when `prev_value` is NaN
    /// due to a gap or a small window.
    pub real_prev_value: f64,

    /// The real value following `values`.
    pub real_next_value: f64,

    pub curr_timestamp: i64,

    /// The index of the output point.
    pub idx: usize,

    /// The lookbehind window.
    pub window: i64,

    pub tsm: Option<&'a mut TimeseriesMap>,
}

impl Default for RollupFuncArg<'_> {
    fn default() -> Self {
        Self {
            prev_value: 0.0,
            prev_timestamp: 0,
            values: &[],
            timestamps: &[],
            real_prev_value: 0.0,
            real_next_value: 0.0,
            curr_timestamp: 0,
            idx: 0,
            window: 0,
            tsm: None,
        }
    }
}

/// A rollup function returning a closure over its scalar args.
pub type BoxedRollupFunc = Arc<dyn Fn(&mut RollupFuncArg) -> f64 + Send + Sync>;

/// A rollup function. The named variants are dispatched statically in the loop over points.
#[derive(Clone)]
pub enum RollupFunc {
    Avg,
    Min,
    Max,
    Sum,
    Count,
    /// `default_rollup` and `last_over_time`.
    Last,
    /// `delta` and `increase`.
    Delta,
    /// `deriv_fast` and `rate`.
    DerivFast,
    Plain(fn(&mut RollupFuncArg) -> f64),
    Boxed(BoxedRollupFunc),
}

impl RollupFunc {
    /// Calculates the value for a single point.
    pub fn call(&self, rfa: &mut RollupFuncArg) -> f64 {
        match self {
            Self::Avg => funcs::rollup_avg(rfa),
            Self::Min => extrema::rollup_min(rfa),
            Self::Max => extrema::rollup_max(rfa),
            Self::Sum => funcs::rollup_sum(rfa),
            Self::Count => funcs::rollup_count(rfa),
            Self::Last => funcs::rollup_default(rfa),
            Self::Delta => funcs::rollup_delta(rfa),
            Self::DerivFast => funcs::rollup_deriv_fast(rfa),
            Self::Plain(f) => f(rfa),
            Self::Boxed(f) => f(rfa),
        }
    }
}

#[cfg(test)]
mod tests;
