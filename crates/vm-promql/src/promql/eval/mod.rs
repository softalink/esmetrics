//! Expression evaluation (`eval.go`).

mod binary;
mod fetch;
mod instant;
mod rollup;

#[cfg(test)]
mod golden_tests;
#[cfg(test)]
mod tests;

use std::thread;

use anyhow::{Context, Result, anyhow};
use metricsql::{AggrFuncExpr, Expr, FuncExpr, RollupExpr};
use vm_runtime::querytracer::Tracer;
use vm_runtime::{flag, gofmt, panicf};
use vm_util::stringsutil::limit_string_len;

use crate::promql::aggr::{AggrFuncArg, get_aggr_func};
use crate::promql::aggr_incremental::{IncrementalAggrFuncContext, get_incremental_aggr_func_callbacks};
use crate::promql::errors::user_readable;
use crate::promql::eval_config::{EvalConfig, eval_number, eval_string};
use crate::promql::rollup::{RollupFunc, get_rollup_func};
use crate::promql::timeseries::Timeseries;
use crate::promql::transform::{TransformFuncArg, get_transform_func};

pub(crate) use instant::has_duplicate_series;
pub(crate) use rollup::align_start_end;

flag!(pub DISABLE_CACHE: bool, "search.disableCache", false,
    "Whether to disable response caching. This may be useful when ingesting historical data. See https://docs.victoriametrics.com/victoriametrics/single-server-victoriametrics/#backfilling . See also -search.resetRollupResultCacheOnStartup");

/// The stack of a thread evaluating a part of a query. Only the used pages are committed.
const EVAL_STACK_SIZE: usize = 16 << 20;

/// Starts an evaluation thread of the given scope.
pub(crate) fn spawn_eval<'scope, T: Send + 'scope>(
    scope: &'scope thread::Scope<'scope, '_>,
    f: impl FnOnce() -> T + Send + 'scope,
) -> thread::ScopedJoinHandle<'scope, T> {
    match thread::Builder::new().stack_size(EVAL_STACK_SIZE).spawn_scoped(scope, f) {
        Ok(handle) => handle,
        Err(err) => panicf!("FATAL: cannot start a query evaluation thread: {}", err),
    }
}

pub(crate) fn join_eval<T>(handle: thread::ScopedJoinHandle<'_, T>) -> T {
    handle.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic))
}

pub(crate) fn eval_expr(qt: &Tracer, ec: &EvalConfig, e: &Expr) -> Result<Vec<Timeseries>> {
    let qt = if qt.enabled() {
        qt.new_child(format_args!(
            "eval: query={}, timeRange={}, step={}, mayCache={}",
            limit_string_len(&e.to_string(), 300),
            ec.time_range_string(),
            ec.step,
            ec.may_cache()
        ))
    } else {
        qt.clone()
    };
    let rv = eval_expr_internal(&qt, ec, e);
    // The query execution is recursive, so the deadline is checked after the function returns.
    if ec.deadline.exceeded() {
        return Err(ec.deadline.exceeded_error());
    }
    let rv = rv?;
    if qt.enabled() {
        let series = rv.len();
        let points_per_series = rv.first().map_or(0, |ts| ts.timestamps.len());
        qt.donef(format_args!(
            "series={series}, points={}, pointsPerSeries={points_per_series}",
            series * points_per_series
        ));
    }
    Ok(rv)
}

fn quoted(e: &impl std::fmt::Display) -> String {
    gofmt::quote(&e.to_string())
}

fn cannot_evaluate(e: &impl std::fmt::Display) -> String {
    format!("cannot evaluate {}", quoted(e))
}

fn series_count(rv: &Result<Vec<Timeseries>>) -> usize {
    rv.as_ref().map_or(0, Vec::len)
}

fn eval_expr_internal(qt: &Tracer, ec: &EvalConfig, e: &Expr) -> Result<Vec<Timeseries>> {
    match e {
        Expr::Metric(_) => {
            let re = RollupExpr::new(e.clone());
            rollup::eval_rollup_func(qt, ec, "default_rollup", RollupFunc::Last, e, &re, None)
                .with_context(|| cannot_evaluate(e))
        }
        Expr::Rollup(re) => rollup::eval_rollup_func(qt, ec, "default_rollup", RollupFunc::Last, e, re, None)
            .with_context(|| cannot_evaluate(e)),
        Expr::Func(fe) => {
            let Some(nrf) = get_rollup_func(&fe.name) else {
                let qt_child = qt.new_child(format_args!("transform {}()", fe.name));
                let rv = eval_transform_func(&qt_child, ec, e, fe);
                qt_child.donef(format_args!("series={}", series_count(&rv)));
                return rv;
            };
            let (args, re) = rollup::eval_rollup_func_args(qt, ec, fe)?;
            let rf = nrf.call(&args).with_context(|| format!("cannot evaluate args for {}", quoted(e)))?;
            let re = re.ok_or_else(|| anyhow!("missing rollup arg in {}", quoted(e)))?;
            rollup::eval_rollup_func(qt, ec, &fe.name, rf, e, &re, None).with_context(|| cannot_evaluate(e))
        }
        Expr::AggrFunc(ae) => {
            let qt_child = qt.new_child(format_args!("aggregate {}()", ae.name));
            let rv = eval_aggr_func(&qt_child, ec, e, ae);
            qt_child.donef(format_args!("series={}", series_count(&rv)));
            rv
        }
        Expr::BinaryOp(be) => {
            let qt_child = qt.new_child(format_args!("binary op {}", gofmt::quote(&be.op)));
            let rv = binary::eval_binary_op(&qt_child, ec, e, be);
            qt_child.donef(format_args!("series={}", series_count(&rv)));
            rv
        }
        Expr::Number(ne) => Ok(eval_number(ec, ne.n)),
        Expr::String(se) => Ok(eval_string(ec, &se.s)),
        Expr::Duration(de) => Ok(eval_number(ec, de.duration(ec.step) as f64 / 1000.0)),
        Expr::Parens(_) | Expr::With(_) => Err(anyhow!("unexpected expression {}", quoted(e))),
    }
}

fn eval_transform_func(qt: &Tracer, ec: &EvalConfig, e: &Expr, fe: &FuncExpr) -> Result<Vec<Timeseries>> {
    let Some(tf) = get_transform_func(&fe.name) else {
        return Err(user_readable(anyhow!("unknown func {}", gofmt::quote(&fe.name))));
    };
    let args = match fe.name.to_lowercase().as_str() {
        "" | "union" => eval_exprs_in_parallel(qt, ec, &fe.args)?,
        _ => eval_exprs_sequentially(qt, ec, &fe.args)?,
    };
    let mut tfa = TransformFuncArg { ec, fe, args };
    tf(&mut tfa).map_err(|err| user_readable(err.context(cannot_evaluate(e))))
}

fn eval_aggr_func(qt: &Tracer, ec: &EvalConfig, e: &Expr, ae: &AggrFuncExpr) -> Result<Vec<Timeseries>> {
    if let Some(callbacks) = get_incremental_aggr_func_callbacks(&ae.name)
        && let Some(arg) = rollup::try_get_arg_rollup_func_with_metric_expr(ae)
    {
        // The optimized path for aggrFunc(rollupFunc(metricExpr)) saves memory for aggregates
        // over a big number of series.
        let (args, re) = rollup::eval_rollup_func_args(qt, ec, &arg.fe)?;
        let rf =
            arg.nrf.call(&args).with_context(|| format!("cannot evaluate args for aggregate func {}", quoted(e)))?;
        let re = re.ok_or_else(|| anyhow!("missing rollup arg in {}", quoted(e)))?;
        let iafc = IncrementalAggrFuncContext::new(ae, callbacks, ec.max_workers()?);
        return rollup::eval_rollup_func(qt, ec, &arg.fe.name, rf, e, &re, Some(&iafc));
    }
    let args = eval_exprs_in_parallel(qt, ec, &ae.args)?;
    let Some(af) = get_aggr_func(&ae.name) else {
        return Err(user_readable(anyhow!("unknown func {}", gofmt::quote(&ae.name))));
    };
    let mut afa = AggrFuncArg { ae, args, ec };
    let qt_child = qt.new_child(format_args!("eval {}", ae.name));
    let rv = af(&mut afa);
    qt_child.done();
    rv.with_context(|| cannot_evaluate(e))
}

fn eval_exprs_sequentially(qt: &Tracer, ec: &EvalConfig, es: &[Expr]) -> Result<Vec<Vec<Timeseries>>> {
    es.iter().map(|e| eval_expr(qt, ec, e)).collect()
}

/// Constants are cheaper to evaluate than to hand over to another thread.
pub(crate) fn is_constant(e: &Expr) -> bool {
    matches!(e, Expr::Number(_) | Expr::String(_) | Expr::Duration(_))
}

fn eval_exprs_in_parallel(qt: &Tracer, ec: &EvalConfig, es: &[Expr]) -> Result<Vec<Vec<Timeseries>>> {
    if es.len() < 2 {
        return eval_exprs_sequentially(qt, ec, es);
    }
    qt.printf(format_args!("eval function args in parallel"));
    let children: Vec<Tracer> = (0..es.len()).map(|i| qt.new_child(format_args!("eval arg {i}"))).collect();
    let eval_arg = &|i: usize| {
        let rv = eval_expr(&children[i], ec, &es[i]);
        children[i].done();
        rv
    };
    // One non-constant arg and all the constants are evaluated on the current thread.
    let inline = es.iter().rposition(|e| !is_constant(e));
    let rvs: Vec<Result<Vec<Timeseries>>> = thread::scope(|scope| {
        let handles: Vec<_> = (0..es.len())
            .map(|i| (!is_constant(&es[i]) && Some(i) != inline).then(|| spawn_eval(scope, move || eval_arg(i))))
            .collect();
        let mut local: Vec<_> = handles.iter().enumerate().map(|(i, h)| h.is_none().then(|| eval_arg(i))).collect();
        handles
            .into_iter()
            .zip(local.drain(..))
            .map(|(handle, rv)| match handle {
                Some(handle) => join_eval(handle),
                None => rv.unwrap_or_else(|| panicf!("BUG: an argument wasn't evaluated")),
            })
            .collect()
    });
    rvs.into_iter().collect()
}
