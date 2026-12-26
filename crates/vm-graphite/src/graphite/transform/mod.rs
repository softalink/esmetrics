//! Port of `transform.go`: the functions of the render API.
//!
//! See <https://graphite.readthedocs.io/en/stable/functions.html>

mod aggregate;
mod alias;
mod combine;
mod filter;
mod generators;
mod holt_winters;
mod moving;
mod percent;
mod pointwise;
mod sort;
mod summarize;

use std::sync::Arc;

use anyhow::{Result, anyhow};

use super::series::{EvalConfig, Series};
use super::source::NextSeries;
use crate::graphiteql::{Expr, FuncExpr};

pub(crate) type TransformFunc = fn(&EvalConfig, &Arc<FuncExpr>) -> Result<NextSeries>;

/// `fe` as the expression of a series.
fn expr_of(fe: &Arc<FuncExpr>) -> Expr {
    Expr::Func(Arc::clone(fe))
}

impl Series {
    /// Sets the name and expression of a transformed series.
    fn set_name(&mut self, expr: &Expr, name: String) {
        self.name = name;
        self.expr = expr.clone();
    }

    /// [`set_name`](Self::set_name) which also makes the name the path expression.
    fn rename(&mut self, expr: &Expr, name: String) {
        self.path_expression.clone_from(&name);
        self.set_name(expr, name);
    }
}

/// Fails unless the number of args is in `min..=max`; `want` completes the error text.
fn check_args(fe: &FuncExpr, min: usize, max: usize, want: &str) -> Result<()> {
    let n = fe.args.len();
    if n < min || n > max {
        return Err(anyhow!("unexpected number of args; got {n}; want {want}"));
    }
    Ok(())
}

/// [`check_args`] with the other error text which Go uses.
fn check_args_expecting(fe: &FuncExpr, min: usize, max: usize, want: &str) -> Result<()> {
    let n = fe.args.len();
    if n < min || n > max {
        return Err(anyhow!("unexpected number of args: {n}; expecting {want}"));
    }
    Ok(())
}

pub(crate) fn get_transform_func(name: &str) -> Option<TransformFunc> {
    use self::aggregate as ag;
    use self::alias as al;
    use self::combine as co;
    use self::filter as fi;
    use self::generators as ge;
    use self::holt_winters as hw;
    use self::moving as mo;
    use self::percent as pe;
    use self::pointwise as pw;
    use self::sort as so;
    use self::summarize as su;
    Some(match name {
        "absolute" => pw::absolute,
        "add" => pw::add,
        "aggregate" => ag::aggregate,
        "aggregateLine" => ag::aggregate_line,
        "aggregateSeriesLists" => ag::aggregate_series_lists,
        "aggregateWithWildcards" => ag::aggregate_with_wildcards,
        "alias" => al::alias,
        "aliasByMetric" => al::alias_by_metric,
        "aliasByNode" | "aliasByTags" => al::alias_by_node,
        "aliasQuery" => al::alias_query,
        "aliasSub" => al::alias_sub,
        "alpha" => al::alpha,
        "applyByNode" => co::apply_by_node,
        "areaBetween" => al::area_between,
        "asPercent" => pe::as_percent,
        "averageAbove" => fi::average_above,
        "averageBelow" => fi::average_below,
        "averageOutsidePercentile" => fi::average_outside_percentile,
        "averageSeries" | "avg" => ag::average_series,
        "averageSeriesWithWildcards" => ag::average_series_with_wildcards,
        "cactiStyle" | "legendValue" | "map" | "mapSeries" | "reduce" | "reduceSeries" => todo_func,
        "changed" => pw::changed,
        "color" => al::color,
        "consolidateBy" => al::consolidate_by,
        "constantLine" => ge::constant_line,
        "countSeries" => ag::count_series,
        "cumulative" => al::cumulative,
        "currentAbove" => fi::current_above,
        "currentBelow" => fi::current_below,
        "dashed" => al::dashed,
        "delay" => pw::delay,
        "derivative" => pw::derivative,
        "diffSeries" => ag::diff_series,
        "diffSeriesLists" => ag::diff_series_lists,
        "divideSeries" => ag::divide_series,
        "divideSeriesLists" => ag::divide_series_lists,
        "drawAsInfinite" => al::draw_as_infinite,
        "events" => ge::events,
        "exclude" => fi::exclude,
        "exp" => pw::exp,
        "exponentialMovingAverage" => mo::exponential_moving_average,
        "fallbackSeries" => co::fallback_series,
        "filterSeries" => fi::filter_series_func,
        "grep" => fi::grep,
        "group" => co::group,
        "groupByNode" => ag::group_by_node,
        "groupByNodes" => ag::group_by_nodes,
        "groupByTags" => ag::group_by_tags,
        "highest" => fi::highest,
        "highestAverage" => fi::highest_average,
        "highestCurrent" => fi::highest_current,
        "highestMax" => fi::highest_max,
        "hitcount" => su::hitcount,
        "holtWintersAberration" => hw::aberration,
        "holtWintersConfidenceArea" => hw::confidence_area,
        "holtWintersConfidenceBands" => hw::confidence_bands,
        "holtWintersForecast" => hw::forecast,
        "identity" => ge::identity,
        "integral" => pw::integral,
        "integralByInterval" => pw::integral_by_interval,
        "interpolate" => pw::interpolate,
        "invert" => pw::invert,
        "isNonNull" => pw::is_non_null,
        "keepLastValue" => pw::keep_last_value,
        "limit" => fi::limit,
        "lineWidth" => al::line_width,
        "linearRegression" => hw::linear_regression,
        "log" | "logarithm" => pw::logarithm,
        "logit" => pw::logit,
        "lowest" => fi::lowest,
        "lowestAverage" => fi::lowest_average,
        "lowestCurrent" => fi::lowest_current,
        "max" | "maxSeries" => ag::max_series,
        "maximumAbove" => fi::maximum_above,
        "maximumBelow" => fi::maximum_below,
        "minMax" => pw::min_max,
        "min" | "minSeries" => ag::min_series,
        "minimumAbove" => fi::minimum_above,
        "minimumBelow" => fi::minimum_below,
        "mostDeviant" => fi::most_deviant,
        "movingAverage" => mo::moving_average,
        "movingMax" => mo::moving_max,
        "movingMedian" => mo::moving_median,
        "movingMin" => mo::moving_min,
        "movingSum" => mo::moving_sum,
        "movingWindow" => mo::moving_window,
        "multiplySeries" => ag::multiply_series,
        "multiplySeriesLists" => ag::multiply_series_lists,
        "multiplySeriesWithWildcards" => ag::multiply_series_with_wildcards,
        "nPercentile" => pe::n_percentile,
        "nonNegativeDerivative" => pw::non_negative_derivative,
        "offset" => pw::offset,
        "offsetToZero" => pw::offset_to_zero,
        "perSecond" => pw::per_second,
        "percentileOfSeries" => pe::percentile_of_series,
        "pow" => pw::pow,
        "powSeries" => ag::pow_series,
        "randomWalk" | "randomWalkFunction" => ge::random_walk,
        "rangeOfSeries" => ag::range_of_series,
        "removeAbovePercentile" => pe::remove_above_percentile,
        "removeAboveValue" => pw::remove_above_value,
        "removeBelowPercentile" => pe::remove_below_percentile,
        "removeBelowValue" => pw::remove_below_value,
        "removeBetweenPercentile" => pe::remove_between_percentile,
        "removeEmptySeries" => fi::remove_empty_series,
        "round" | "roundFunction" => pw::round_function,
        "scale" => pw::scale,
        "scaleToSeconds" => pw::scale_to_seconds,
        "secondYAxis" => al::second_y_axis,
        "seriesByTag" => ge::series_by_tag,
        "setXFilesFactor" | "xFilesFactor" => co::set_x_files_factor,
        "sigmoid" => pw::sigmoid,
        "sin" | "sinFunction" => ge::sin_function,
        "smartSummarize" => su::smart_summarize,
        "sortBy" => so::sort_by,
        "sortByMaxima" => so::sort_by_maxima,
        "sortByMinima" => so::sort_by_minima,
        "sortByName" => so::sort_by_name,
        "sortByTotal" => so::sort_by_total,
        "squareRoot" => pw::square_root,
        "stacked" => pw::stacked,
        "stddevSeries" => ag::stddev_series,
        "stdev" => mo::stdev,
        "substr" => al::substr,
        "sum" | "sumSeries" => ag::sum_series,
        "sumSeriesLists" => ag::sum_series_lists,
        "sumSeriesWithWildcards" => ag::sum_series_with_wildcards,
        "summarize" => su::summarize_func,
        "threshold" => ge::threshold,
        "time" | "timeFunction" => ge::time_function,
        "timeShift" => co::time_shift,
        "timeSlice" => co::time_slice,
        "timeStack" => co::time_stack,
        "transformNull" => co::transform_null,
        "unique" => co::unique,
        "useSeriesAbove" => co::use_series_above,
        "verticalLine" => ge::vertical_line,
        "weightedAverage" => ag::weighted_average,
        _ => return None,
    })
}

fn todo_func(_: &EvalConfig, _: &Arc<FuncExpr>) -> Result<NextSeries> {
    Err(anyhow!("TODO: implement this function"))
}

#[cfg(test)]
mod tests;
