//! Query execution (`exec.go`).

use std::collections::HashSet;
use std::sync::Arc;
use std::thread;

use anyhow::{Context, Result, anyhow, bail};
use esm_encoding::decimal::round_to_decimal_digits;
use esm_runtime::querytracer::Tracer;
use esm_runtime::{clock, flag, warnf};
use metricsql::{Expr, is_likely_invalid};

use crate::promql::active_queries;
use crate::promql::errors::InvalidParamError;
use crate::promql::eval::{EVAL_STACK_SIZE, eval_expr};
use crate::promql::eval_config::EvalConfig;
use crate::promql::parser::parse_promql_with_cache;
use crate::promql::timeseries::{
    Timeseries, marshal_metric_name_sorted, remove_empty_series, sort_series_by_metric_name, string_metric_name,
};
use crate::querystats;

flag!(pub MAX_RESPONSE_SERIES: i64, "search.maxResponseSeries", 0,
    "The maximum number of time series which can be returned from /api/v1/query and /api/v1/query_range . The limit is disabled if it equals to 0. See also -search.maxPointsPerTimeseries and -search.maxUniqueTimeseries");
flag!(pub DISABLE_IMPLICIT_CONVERSION: bool, "search.disableImplicitConversion", false,
    "Whether to return an error for queries that rely on implicit subquery conversions, see https://docs.victoriametrics.com/victoriametrics/metricsql/#subqueries for details. See also -search.logImplicitConversion.");
flag!(pub LOG_IMPLICIT_CONVERSION: bool, "search.logImplicitConversion", false,
    "Whether to log queries with implicit subquery conversions, see https://docs.victoriametrics.com/victoriametrics/metricsql/#subqueries for details. Such conversion can be disabled using -search.disableImplicitConversion.");

/// Longer queries may nest deeply enough to overflow the stack of the caller.
const MAX_QUERY_LEN_ON_CALLER_STACK: usize = 256;

/// Executes `q` over the time range of `ec`. The series of the result have values at the
/// timestamps of `ec`, or only at the first one if `is_first_point_only` is set.
pub fn exec(qt: &Tracer, ec: &EvalConfig, q: &str, is_first_point_only: bool) -> Result<Vec<Timeseries>> {
    let start_nanos = clock::monotonic_nanos();
    let rv = exec_internal(qt, ec, q, is_first_point_only);
    if let Some(qs) = &ec.query_stats {
        qs.add_execution_time(start_nanos);
    }
    if querystats::enabled() {
        let memory_usage = ec.query_stats.as_ref().map_or(0, |qs| qs.memory_usage());
        querystats::register_query(ec.tenants.owner(), q, ec.end.wrapping_sub(ec.start), start_nanos, memory_usage);
    }
    rv
}

fn exec_internal(qt: &Tracer, ec: &EvalConfig, q: &str, is_first_point_only: bool) -> Result<Vec<Timeseries>> {
    ec.validate();

    let e = parse_promql_with_cache(q).map_err(InvalidParamError)?;

    let disable = *DISABLE_IMPLICIT_CONVERSION.get();
    let log = *LOG_IMPLICIT_CONVERSION.get();
    if (disable || log) && is_likely_invalid(&e) {
        if disable {
            // The query isn't added to the message, since the caller adds it.
            return Err(InvalidParamError(anyhow!(
                "query requires implicit conversion and is rejected according to -search.disableImplicitConversion command-line flag. See https://docs.victoriametrics.com/victoriametrics/metricsql/#implicit-query-conversions for details"
            ))
            .into());
        }
        warnf!(
            "query={} requires implicit conversion, see https://docs.victoriametrics.com/victoriametrics/metricsql/#implicit-query-conversions for details",
            e
        );
    }

    let mut rv = {
        let _active = active_queries::add(ec, q);
        eval_with_enough_stack(qt, ec, q, &e)?
    };
    if is_first_point_only {
        // Remove all the points except the first one from every series.
        if let Some(first) = rv.first() {
            let timestamps: Arc<[i64]> = Arc::from(&first.timestamps[..1]);
            for ts in &mut rv {
                ts.values.truncate(1);
                ts.timestamps = timestamps.clone();
            }
        }
        qt.printf(format_args!("leave only the first point in every series"));
    }
    let may_sort = may_sort_results(&e);
    let mut result = timeseries_to_result(rv, may_sort)?;
    let max_series = usize::try_from(*MAX_RESPONSE_SERIES.get()).unwrap_or(0);
    if max_series > 0 && result.len() > max_series {
        bail!(
            "the response contains more than -search.maxResponseSeries={max_series} time series: {} series; either increase -search.maxResponseSeries or change the query in order to return smaller number of series",
            result.len()
        );
    }
    if may_sort {
        qt.printf(format_args!("sort series by metric name and labels"));
    } else {
        qt.printf(format_args!("do not sort series by metric name and labels"));
    }
    let n = ec.round_digits;
    if n < 100 {
        for v in result.iter_mut().flat_map(|ts| &mut ts.values) {
            *v = round_to_decimal_digits(*v, n);
        }
        qt.printf(format_args!("round series values to {n} decimal digits after the point"));
    }
    Ok(result)
}

fn eval_with_enough_stack(qt: &Tracer, ec: &EvalConfig, q: &str, e: &Expr) -> Result<Vec<Timeseries>> {
    if q.len() <= MAX_QUERY_LEN_ON_CALLER_STACK {
        return eval_expr(qt, ec, e);
    }
    // This thread isn't subject to the limit on evaluation threads, since the stack of the
    // caller may be too small for the query.
    thread::scope(|scope| {
        let handle = thread::Builder::new()
            .stack_size(EVAL_STACK_SIZE)
            .spawn_scoped(scope, || eval_expr(qt, ec, e))
            .context("cannot start a query evaluation thread")?;
        handle.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic))
    })
}

fn may_sort_results(e: &Expr) -> bool {
    // These results are already sorted. `a or b` isn't sorted, the same way as in Prometheus.
    match e {
        Expr::Func(fe) => !matches!(
            fe.name.to_lowercase().as_str(),
            "sort"
                | "sort_desc"
                | "limit_offset"
                | "sort_by_label"
                | "sort_by_label_desc"
                | "sort_by_label_numeric"
                | "sort_by_label_numeric_desc"
        ),
        Expr::AggrFunc(ae) => !matches!(
            ae.name.to_lowercase().as_str(),
            "topk"
                | "bottomk"
                | "outliersk"
                | "topk_max"
                | "topk_min"
                | "topk_avg"
                | "topk_median"
                | "topk_last"
                | "bottomk_max"
                | "bottomk_min"
                | "bottomk_avg"
                | "bottomk_median"
                | "bottomk_last"
        ),
        Expr::BinaryOp(be) => !be.op.eq_ignore_ascii_case("or"),
        _ => true,
    }
}

fn timeseries_to_result(mut tss: Vec<Timeseries>, may_sort: bool) -> Result<Vec<Timeseries>> {
    remove_empty_series(&mut tss);
    if may_sort {
        sort_series_by_metric_name(&mut tss);
    }
    let mut seen = HashSet::with_capacity(tss.len());
    let mut key = Vec::new();
    for ts in &mut tss {
        key.clear();
        marshal_metric_name_sorted(&mut key, &mut ts.metric_name);
        if !seen.insert(key.clone()) {
            bail!("duplicate output timeseries: {}", string_metric_name(&mut ts.metric_name));
        }
    }
    Ok(tss)
}

#[cfg(test)]
#[path = "exec_tests.rs"]
mod tests;
