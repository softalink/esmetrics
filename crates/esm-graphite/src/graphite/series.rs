//! The `series` and `evalConfig` types of `eval.go`.

use std::collections::BTreeMap;
use std::sync::Arc;

use anyhow::{Result, ensure};
use esm_promql::searchutil::Deadline;
use esm_promql::storage::TagFilter;
use esm_runtime::flag;

use super::aggr::AggrFunc;
use super::storage::GraphiteStorage;
use super::time::Location;
use crate::graphiteql::Expr;

flag!(pub(crate) MAX_GRAPHITE_SERIES: i64, "search.maxGraphiteSeries", 300_000,
    "The maximum number of unique time series the storage can return for a request to the Graphite /render or /tags/findSeries API. \
     In cluster version the limit applies to each esstorage node separately. The effective limitation will be capped by the explicitly set corresponding value -search.maxUniqueTimeseries on esstorage or esmetrics side for the Graphite /render API. \
     See https://docs.victoriametrics.com/victoriametrics/integrations/graphite/#render-api");

flag!(pub(crate) MAX_GRAPHITE_PATH_EXPRESSION_LEN: i64, "search.maxGraphitePathExpressionLen", 1024,
    "The maximum length of pathExpression field in Graphite series. \
     Longer expressions are truncated to prevent memory exhaustion on complex nested queries. Set to 0 to disable truncation.");

pub(crate) fn max_graphite_series() -> usize {
    usize::try_from(*MAX_GRAPHITE_SERIES.get()).unwrap_or(0)
}

/// The maximum number of points of a series which a function may create. Go has no limit and
/// runs out of memory instead, which would abort the process here.
const MAX_POINTS: i64 = 50_000_000;

/// Go's `int(f)` on amd64.
pub(crate) fn go_int(f: f64) -> i64 {
    if (-9.223372036854776e18..9.223372036854776e18).contains(&f) { f as i64 } else { i64::MIN }
}

#[derive(Clone)]
pub(crate) struct EvalConfig {
    pub storage: Arc<dyn GraphiteStorage>,
    /// Stands in for Go's request context.
    pub deadline: Deadline,
    pub start_time: i64,
    pub end_time: i64,
    pub storage_step: i64,
    /// The time of the request in milliseconds.
    pub current_time: i64,
    /// The time zone of the request time.
    pub location: Location,
    /// 0 means that `consolidate_func` is applied if at least a single non-NaN data point exists
    /// on the given step, and 1 that all the data points must be non-NaN.
    pub x_files_factor: f64,
    /// Enforced tag filters.
    pub etfs: Arc<Vec<Vec<TagFilter>>>,
    /// The original query, for logging.
    pub original_query: Arc<str>,
    /// The number of function calls around the expression being evaluated, across the queries
    /// which functions build and evaluate.
    pub depth: usize,
}

impl EvalConfig {
    pub fn points_len(&self, step: i64) -> Result<usize> {
        points_len(self.start_time, self.end_time, step)
    }

    pub fn new_timestamps(&self, step: i64) -> Result<Vec<i64>> {
        let n = self.points_len(step)?;
        Ok((0..n as i64).map(|i| self.start_time + i * step).collect())
    }
}

/// `int((end - start) / step)`, which is zero where Go would panic.
pub(crate) fn points_len(start: i64, end: i64, step: i64) -> Result<usize> {
    let n = end.saturating_sub(start).checked_div(step).unwrap_or(0).max(0);
    ensure!(n <= MAX_POINTS, "too many points per series: {n}; mustn't exceed {MAX_POINTS}");
    Ok(n as usize)
}

pub(crate) struct Series {
    pub name: String,
    pub tags: BTreeMap<String, String>,
    pub timestamps: Vec<i64>,
    pub values: Vec<f64>,
    /// The current path expression, like Graphite has.
    pub path_expression: String,
    pub expr: Expr,
    /// Applied to raw samples in order to generate data points aligned to the given step.
    pub consolidate_func: Option<AggrFunc>,
    /// See [`EvalConfig::x_files_factor`].
    pub x_files_factor: f64,
    pub step: i64,
}

impl Series {
    pub fn new(name: String, expr: Expr, timestamps: Vec<i64>, values: Vec<f64>, step: i64) -> Self {
        Self {
            path_expression: name.clone(),
            tags: super::names::unmarshal_tags(&name),
            name,
            timestamps,
            values,
            expr,
            consolidate_func: None,
            x_files_factor: 0.0,
            step,
        }
    }

    pub fn tag(&mut self, key: impl Into<String>, value: impl Into<String>) {
        self.tags.insert(key.into(), value.into());
    }

    pub fn consolidate(&mut self, ec: &EvalConfig, step: i64) -> Result<()> {
        let aggr_func = self.consolidate_func.unwrap_or(AggrFunc::Avg);
        let x_files_factor = if self.x_files_factor <= 0.0 { ec.x_files_factor } else { self.x_files_factor };
        self.summarize(aggr_func, ec.start_time, ec.end_time, step, x_files_factor)
    }

    pub fn summarize(
        &mut self,
        aggr_func: AggrFunc,
        start_time: i64,
        end_time: i64,
        step: i64,
        x_files_factor: f64,
    ) -> Result<()> {
        let (timestamps, values) =
            summarize(&self.timestamps, &self.values, aggr_func, start_time, end_time, step, x_files_factor)?;
        self.timestamps = timestamps;
        self.values = values;
        self.step = step;
        Ok(())
    }
}

/// Returns the aggregates of the samples over the steps of `[start_time, end_time)`.
pub(crate) fn summarize(
    timestamps: &[i64],
    values: &[f64],
    aggr_func: AggrFunc,
    start_time: i64,
    end_time: i64,
    step: i64,
    x_files_factor: f64,
) -> Result<(Vec<i64>, Vec<f64>)> {
    let n = points_len(start_time, end_time, step)?;
    let len = timestamps.len().min(values.len());
    let mut dst_timestamps = Vec::with_capacity(n);
    let mut dst_values = Vec::with_capacity(n);
    let mut ts = start_time;
    let mut i = 0;
    for _ in 0..n {
        let ts_end = ts + step;
        let mut j = i;
        while j < len && timestamps[j] < ts_end {
            j += 1;
        }
        if i == j && i > 0 && ts - timestamps[i - 1] <= 2000 {
            // The current [ts ... ts_end) interval has no samples, but the last sample of the
            // previous interval is closer than 2 seconds to the current one. Consider that it
            // belongs to the current interval, since this may be caused by ingestion jitter.
            i -= 1;
        }
        dst_values.push(aggr_func.apply(x_files_factor, &values[i..j]));
        dst_timestamps.push(ts);
        ts = ts_end;
        i = j;
    }
    Ok((dst_timestamps, dst_values))
}
