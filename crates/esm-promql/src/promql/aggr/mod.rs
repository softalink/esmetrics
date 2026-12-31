//! Aggregate functions (`aggr.go`).

mod funcs;
mod quantile;
mod topk;

pub use funcs::mode_no_nans;
pub(crate) use quantile::{IQR_PHIS, quantile, quantile_sorted, quantiles};

use std::collections::HashMap;

use anyhow::{Result, bail};
use esm_runtime::{flag, panicf};
use metricsql::{AggrFuncExpr, ModifierExpr};

use crate::promql::eval_config::EvalConfig;
use crate::promql::timeseries::{Timeseries, marshal_metric_name_sorted, remove_empty_series};
use crate::storage::MetricName;

flag!(pub MAX_SERIES_PER_AGGR_FUNC: i64, "search.maxSeriesPerAggrFunc", 1_000_000,
    "The maximum number of time series an aggregate MetricsQL function can generate");

/// The evaluated args of an aggregate function.
pub struct AggrFuncArg<'a> {
    pub args: Vec<Vec<Timeseries>>,
    pub ae: &'a AggrFuncExpr,
    pub ec: &'a EvalConfig,
}

pub type AggrFunc = fn(&mut AggrFuncArg) -> Result<Vec<Timeseries>>;

/// Returns the aggregate function with the given name.
pub fn get_aggr_func(name: &str) -> Option<AggrFunc> {
    use funcs::*;
    use quantile::*;
    use topk::*;
    let f: AggrFunc = match name.to_lowercase().as_str() {
        "any" => aggr_func_any,
        "avg" => |afa| apply(afa, aggr_func_avg),
        "bottomk" => |afa| aggr_func_topk(afa, true),
        "bottomk_avg" => |afa| aggr_func_range_topk(afa, avg_value, true),
        "bottomk_max" => |afa| aggr_func_range_topk(afa, max_value, true),
        "bottomk_median" => |afa| aggr_func_range_topk(afa, median_value, true),
        "bottomk_last" => |afa| aggr_func_range_topk(afa, last_value, true),
        "bottomk_min" => |afa| aggr_func_range_topk(afa, min_value, true),
        "count" => |afa| apply(afa, aggr_func_count),
        "count_values" => aggr_func_count_values,
        "distinct" => |afa| apply(afa, aggr_func_distinct),
        "geomean" => |afa| apply(afa, aggr_func_geomean),
        "group" => |afa| apply(afa, aggr_func_group),
        "histogram" => |afa| apply(afa, aggr_func_histogram),
        "limitk" => aggr_func_limitk,
        "mad" => |afa| apply(afa, aggr_func_mad),
        "max" => |afa| apply(afa, aggr_func_max),
        "median" => aggr_func_median,
        "min" => |afa| apply(afa, aggr_func_min),
        "mode" => |afa| apply(afa, aggr_func_mode),
        "outliers_iqr" => aggr_func_outliers_iqr,
        "outliers_mad" => aggr_func_outliers_mad,
        "outliersk" => aggr_func_outliersk,
        "quantile" => aggr_func_quantile,
        "quantiles" => aggr_func_quantiles,
        "share" => aggr_func_share,
        "stddev" => |afa| apply(afa, aggr_func_stddev),
        "stdvar" => |afa| apply(afa, aggr_func_stdvar),
        "sum" => |afa| apply(afa, aggr_func_sum),
        "sum2" => |afa| apply(afa, aggr_func_sum2),
        "topk" => |afa| aggr_func_topk(afa, false),
        "topk_avg" => |afa| aggr_func_range_topk(afa, avg_value, false),
        "topk_max" => |afa| aggr_func_range_topk(afa, max_value, false),
        "topk_median" => |afa| aggr_func_range_topk(afa, median_value, false),
        "topk_last" => |afa| aggr_func_range_topk(afa, last_value, false),
        "topk_min" => |afa| aggr_func_range_topk(afa, min_value, false),
        "zscore" => aggr_func_zscore,
        _ => return None,
    };
    Some(f)
}

/// Values grouped by marshaled metric name, iterated in insertion order.
pub(crate) struct Groups<T> {
    index: HashMap<Vec<u8>, usize>,
    pub keys: Vec<Vec<u8>>,
    pub groups: Vec<T>,
}

impl<T> Default for Groups<T> {
    fn default() -> Self {
        Self { index: HashMap::new(), keys: Vec::new(), groups: Vec::new() }
    }
}

impl<T> Groups<T> {
    pub fn len(&self) -> usize {
        self.groups.len()
    }

    pub fn position(&self, key: &[u8]) -> Option<usize> {
        self.index.get(key).copied()
    }

    /// Adds a group for a key which isn't present yet and returns its index.
    pub fn insert(&mut self, key: &[u8], value: T) -> usize {
        let i = self.groups.len();
        self.index.insert(key.to_vec(), i);
        self.keys.push(key.to_vec());
        self.groups.push(value);
        i
    }
}

/// Appends all the args into the first one.
fn get_aggr_timeseries(args: &mut Vec<Vec<Timeseries>>) -> Result<Vec<Timeseries>> {
    if args.is_empty() {
        bail!("expecting at least one arg");
    }
    let mut it = std::mem::take(args).into_iter();
    let mut tss = it.next().unwrap_or_default();
    for arg in it {
        tss.extend(arg);
    }
    Ok(tss)
}

/// Removes the labels which aren't part of the group.
pub(crate) fn remove_group_tags(metric_name: &mut MetricName, modifier: &ModifierExpr) {
    match modifier.op.to_lowercase().as_str() {
        "" | "by" => metric_name.remove_tags_on(&modifier.args),
        "without" => {
            metric_name.remove_tags_ignoring(&modifier.args);
            // Reset the metric group as Prometheus does on `aggr(...) without (...)`.
            metric_name.reset_metric_group();
        }
        op => panicf!("BUG: unknown group modifier: {:?}", op),
    }
}

/// Applies `afe` to every group of `tss`.
fn aggr_func_ext(
    mut afe: impl FnMut(Vec<Timeseries>) -> Vec<Timeseries>,
    tss: Vec<Timeseries>,
    modifier: &ModifierExpr,
    max_series: i64,
    keep_original: bool,
) -> Result<Vec<Timeseries>> {
    let m = aggr_prepare_series(tss, modifier, max_series, keep_original);
    let mut rvs = Vec::with_capacity(m.len());
    for tss in m.groups {
        rvs.extend(afe(tss));
    }
    Ok(rvs)
}

/// Groups the series. Unless `keep_original` is set, their names are replaced by the group names.
fn aggr_prepare_series(
    mut tss: Vec<Timeseries>,
    modifier: &ModifierExpr,
    max_series: i64,
    keep_original: bool,
) -> Groups<Vec<Timeseries>> {
    // Series with all NaNs are ignored by aggregate functions.
    remove_empty_series(&mut tss);
    let mut m: Groups<Vec<Timeseries>> = Groups::default();
    let mut key = Vec::new();
    let mut copy = MetricName::default();
    for mut ts in tss {
        let mn = if keep_original {
            copy.copy_from(&ts.metric_name);
            &mut copy
        } else {
            &mut ts.metric_name
        };
        remove_group_tags(mn, modifier);
        key.clear();
        marshal_metric_name_sorted(&mut key, mn);
        let i = match m.position(&key) {
            Some(i) => i,
            None => {
                if max_series > 0 && m.len() >= max_series as usize {
                    // The limit on time series after grouping is reached.
                    continue;
                }
                m.insert(&key, Vec::new())
            }
        };
        m.groups[i].push(ts);
    }
    m
}

/// Runs an aggregate function which reduces every group on its own.
fn apply(afa: &mut AggrFuncArg, afe: fn(Vec<Timeseries>) -> Vec<Timeseries>) -> Result<Vec<Timeseries>> {
    let tss = get_aggr_timeseries(&mut afa.args)?;
    aggr_func_ext(afe, tss, &afa.ae.modifier, afa.ae.limit, false)
}

#[cfg(test)]
mod tests;
