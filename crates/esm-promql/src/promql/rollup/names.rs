//! Per-function properties and the `aggr_over_time` args.
use anyhow::{Result, bail};
use esm_runtime::panicf;
use metricsql::Expr;

use super::config::rollup_aggr_func;

/// Functions which need the previous sample before the lookbehind window.
const NEED_SILENCE_INTERVAL: &[&str] = &[
    "ascent_over_time",
    "changes",
    "decreases_over_time",
    // default_rollup implicitly relies on the previous samples in order to fill gaps.
    "default_rollup",
    "delta",
    "deriv_fast",
    "descent_over_time",
    "idelta",
    "ideriv",
    "increase",
    "increase_pure",
    "increases_over_time",
    "integrate",
    "irate",
    "lag",
    "lifetime",
    "rate",
    "resets",
    "rollup",
    "rollup_candlestick",
    "rollup_delta",
    "rollup_deriv",
    "rollup_increase",
    "rollup_rate",
    "rollup_scrape_interval",
    "scrape_interval",
    "tlast_change_over_time",
];

/// Whether the rollup function needs a silence interval before the start of the time range.
pub fn need_silence_interval(func_name: &str) -> bool {
    NEED_SILENCE_INTERVAL.contains(&func_name)
}

/// VictoriaMetrics may extend the lookbehind window of these functions, so that it contains
/// enough points for non-empty results when zooming in a graph built with `func(metric)`.
pub(super) const CAN_ADJUST_WINDOW: &[&str] = &[
    "default_rollup",
    "deriv",
    "deriv_fast",
    "ideriv",
    "irate",
    "rate",
    "rate_over_sum",
    "rollup",
    "rollup_candlestick",
    "rollup_deriv",
    "rollup_rate",
    "rollup_scrape_interval",
    "scrape_interval",
    "timestamp",
];

/// Functions which need counter resets removed from the input samples.
pub(super) const REMOVE_COUNTER_RESETS: &[&str] = &[
    "increase",
    "increase_prometheus",
    "increase_pure",
    "irate",
    "rate",
    "rate_prometheus",
    "rollup_increase",
    "rollup_rate",
];

/// The number of samples scanned per call by the functions which don't scan all of them; 0 otherwise.
pub(super) fn samples_scanned_per_call(func_name: &str) -> u64 {
    match func_name {
        "absent_over_time"
        | "count_over_time"
        | "default_rollup"
        | "first_over_time"
        | "lag"
        | "last_over_time"
        | "present_over_time"
        | "tfirst_over_time"
        | "timestamp"
        | "timestamp_with_name"
        | "tlast_over_time" => 1,
        "delta"
        | "delta_prometheus"
        | "deriv_fast"
        | "idelta"
        | "ideriv"
        | "increase"
        | "increase_prometheus"
        | "increase_pure"
        | "irate"
        | "lifetime"
        | "rate"
        | "rate_prometheus"
        | "scrape_interval" => 2,
        _ => 0,
    }
}

/// Functions which don't change the physical meaning of the series, so they keep the metric name.
pub const ROLLUP_FUNCS_KEEP_METRIC_NAME: &[&str] = &[
    "avg_over_time",
    "default_rollup",
    "first_over_time",
    "geomean_over_time",
    "hoeffding_bound_lower",
    "hoeffding_bound_upper",
    "holt_winters",
    "iqr_over_time",
    "last_over_time",
    "max_over_time",
    "median_over_time",
    "min_over_time",
    "mode_over_time",
    "predict_linear",
    "quantile_over_time",
    "quantiles_over_time",
    "rollup",
    "rollup_candlestick",
    "timestamp_with_name",
];

/// Returns the function names passed to `aggr_over_time(...)`, optionally wrapped into an aggregate.
pub fn get_rollup_aggr_func_names(expr: &Expr) -> Result<Vec<String>> {
    // This is for incremental aggregate function case: sum(aggr_over_time(...)).
    let expr = match expr {
        Expr::AggrFunc(afe) => &afe.args[0],
        e => e,
    };
    let Expr::Func(fe) = expr else {
        panicf!("BUG: unexpected expression; want metricsql.FuncExpr; value: {}", expr);
    };
    if !fe.name.eq_ignore_ascii_case("aggr_over_time") {
        panicf!("BUG: unexpected function name: {:?}; want `aggr_over_time`", fe.name);
    }
    if fe.args.len() != 2 {
        bail!("unexpected number of args to aggr_over_time(); got {}; want 2", fe.args.len());
    }
    let mut names = Vec::new();
    match &fe.args[0] {
        Expr::String(se) => names.push(String::from_utf8_lossy(&se.s).into_owned()),
        arg => {
            let Expr::Func(list) = arg else { bail!(not_a_name(arg)) };
            if !list.name.is_empty() {
                bail!(not_a_name(arg));
            }
            for e in &list.args {
                let Expr::String(se) = e else {
                    bail!("{e} cannot be passed here; expecting quoted aggregate function name");
                };
                names.push(String::from_utf8_lossy(&se.s).into_owned());
            }
        }
    }
    if names.is_empty() {
        bail!("aggr_over_time() must contain at least a single aggregate function name");
    }
    for s in &names {
        if rollup_aggr_func(s).is_none() {
            bail!(
                "{} cannot be used in `aggr_over_time` function; expecting quoted aggregate function name",
                esm_runtime::gofmt::quote(s)
            );
        }
    }
    Ok(names)
}

fn not_a_name(arg: &Expr) -> String {
    format!(
        "{arg} cannot be passed to aggr_over_time(); expecting quoted aggregate function name or a list of quoted aggregate function names"
    )
}
