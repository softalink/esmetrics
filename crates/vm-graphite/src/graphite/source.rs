//! `nextSeriesFunc`: the pull-based series streams of the evaluation, and the storage one.
//!
//! Dropping a stream releases its resources, so Go's `drainAllSeries` calls on errors aren't
//! needed. Go calls some transforms concurrently; here they all run on the request thread.

use std::time::Duration;

use anyhow::{Result, anyhow};
use crossbeam_channel::{Receiver, SendTimeoutError, Sender, bounded};
use vm_promql::promql::{SearchQuery, Series as RawSeries};
use vm_runtime::errorf;
use vm_runtime::querytracer::Tracer;

use super::aggr::AggrFunc;
use super::series::{EvalConfig, Series, summarize};
use super::{names, tags_api};
use crate::graphiteql::Expr;

/// Returns the next series, or `None` if there are no more of them.
pub(crate) type NextSeries = Box<dyn FnMut() -> Result<Option<Series>>>;

pub(crate) fn multi_series(series: Vec<Series>) -> NextSeries {
    let mut it = series.into_iter();
    Box::new(move || Ok(it.next()))
}

pub(crate) fn single_series(series: Series) -> NextSeries {
    multi_series(vec![series])
}

pub(crate) fn zero_series() -> NextSeries {
    multi_series(Vec::new())
}

/// Passes the series through `f`, which returns false for series to skip.
pub(crate) fn filter_series(
    mut next: NextSeries,
    mut f: impl FnMut(&mut Series) -> Result<bool> + 'static,
) -> NextSeries {
    Box::new(move || {
        while let Some(mut s) = next()? {
            if f(&mut s)? {
                return Ok(Some(s));
            }
        }
        Ok(None)
    })
}

/// Passes the series through `f`.
pub(crate) fn map_series(next: NextSeries, mut f: impl FnMut(&mut Series) + 'static) -> NextSeries {
    filter_series(next, move |s| {
        f(s);
        Ok(true)
    })
}

/// Concatenates the streams. A non-`None` `expr` is assigned to every series.
pub(crate) fn series_group(streams: Vec<NextSeries>, expr: Option<Expr>) -> NextSeries {
    let mut streams = streams.into_iter();
    let mut current = streams.next();
    Box::new(move || {
        while let Some(next) = current.as_mut() {
            if let Some(mut s) = next()? {
                if let Some(expr) = &expr {
                    s.expr = expr.clone();
                }
                return Ok(Some(s));
            }
            current = streams.next();
        }
        Ok(None)
    })
}

pub(crate) fn for_each_series(mut next: NextSeries, mut f: impl FnMut(Series) -> Result<()>) -> Result<()> {
    while let Some(s) = next()? {
        f(s)?;
    }
    Ok(())
}

pub(crate) fn fetch_all_series(next: NextSeries) -> Result<Vec<Series>> {
    let mut series = Vec::new();
    for_each_series(next, |s| {
        series.push(s);
        Ok(())
    })?;
    Ok(series)
}

/// Returns the step of the first series, or `step` if there are none.
pub(crate) fn peek_step(next: &mut NextSeries, step: i64) -> Result<i64> {
    let mut first = next()?;
    let step = first.as_ref().map_or(step, |s| s.step);
    let mut rest = std::mem::replace(next, zero_series());
    *next = Box::new(move || match first.take() {
        Some(s) => Ok(Some(s)),
        None => rest(),
    });
    Ok(step)
}

/// Returns the series consolidated to the step of the first one, and the step.
pub(crate) fn fetch_normalized_series(ec: &EvalConfig, mut next: NextSeries) -> Result<(Vec<Series>, i64)> {
    let step = peek_step(&mut next, ec.storage_step)?;
    let mut series = Vec::new();
    for_each_series(next, |mut s| {
        s.consolidate(ec, step)?;
        series.push(s);
        Ok(())
    })?;
    Ok((series, step))
}

enum Message {
    Series(Box<Series>),
    Done(Result<()>),
}

/// `storage.SearchQuery.String`
pub(crate) fn search_query_string(sq: &SearchQuery) -> String {
    let filters: Vec<String> = sq
        .tag_filterss
        .iter()
        .map(|tfs| format!("{{{}}}", tfs.iter().map(ToString::to_string).collect::<Vec<_>>().join(",")))
        .collect();
    let time = vm_promql::storage::timestamp_to_human_readable_format;
    format!(
        "accountID=0, projectID=0, filters=[{}], timeRange=[{}..{}]",
        filters.join(" "),
        time(sq.min_timestamp),
        time(sq.max_timestamp)
    )
}

/// Streams the series found by `sq`. The search runs on a thread of its own, since the
/// storage pushes the series, while the evaluation pulls them.
pub(crate) fn search_series(
    ec: &EvalConfig,
    sq: SearchQuery,
    expr: Expr,
    path_expression: String,
) -> Result<NextSeries> {
    let query = search_query_string(&sq);
    let context = move || format!("cannot fetch data for {}", vm_runtime::gofmt::quote(&query));
    let (found_tx, found_rx) = bounded::<Result<()>>(1);
    let (start_tx, start_rx) = bounded::<()>(1);
    let (tx, rx) = bounded::<Message>(vm_runtime::cgroup::available_cpus().max(1));
    let ec = ec.clone();
    std::thread::Builder::new()
        .name("graphite-search".to_owned())
        .spawn(move || {
            let qt = Tracer::new(false, format_args!(""));
            let series_set = match ec.storage.search(&qt, &sq, &ec.deadline) {
                Ok(series_set) => series_set,
                Err(e) => {
                    let _ = found_tx.send(Err(e));
                    return;
                }
            };
            // Don't unpack any data until the first series is needed.
            if found_tx.send(Ok(())).is_err() || start_rx.recv().is_err() {
                return;
            }
            let result = series_set.run_parallel(&qt, &|rs, _| {
                let s = new_series(&ec, rs, &expr, &path_expression)?;
                send_series(&ec, &tx, s, &expr)
            });
            let _ = tx.send(Message::Done(result));
        })
        .map_err(|e| anyhow!("cannot start a search thread: {e}"))
        .and_then(|_| found_rx.recv().map_err(|_| anyhow!("BUG: the search thread has failed"))?)
        .map_err(|e| e.context(context()))?;
    Ok(receive_series(start_tx, rx))
}

fn receive_series(start: Sender<()>, rx: Receiver<Message>) -> NextSeries {
    let mut start = Some(start);
    let mut done = false;
    Box::new(move || {
        if done {
            return Ok(None);
        }
        if let Some(start) = start.take() {
            let _ = start.send(());
        }
        match rx.recv() {
            Ok(Message::Series(s)) => Ok(Some(*s)),
            Ok(Message::Done(result)) => {
                done = true;
                result.map(|()| None)
            }
            Err(_) => Err(anyhow!("BUG: the search thread has failed")),
        }
    })
}

fn new_series(ec: &EvalConfig, rs: &RawSeries, expr: &Expr, path_expression: &str) -> Result<Series> {
    let name_with_tags = tags_api::get_canonical_path(&rs.metric_name);
    let tags = names::unmarshal_tags(&name_with_tags);
    let (timestamps, values) =
        summarize(&rs.timestamps, &rs.values, AggrFunc::Avg, ec.start_time, ec.end_time, ec.storage_step, 0.0)?;
    Ok(Series {
        name: tags.get("name").cloned().unwrap_or_default(),
        tags,
        timestamps,
        values,
        path_expression: path_expression.to_owned(),
        expr: expr.clone(),
        consolidate_func: None,
        x_files_factor: 0.0,
        step: ec.storage_step,
    })
}

/// Fails if the consumer of the series is gone, which stops the search.
fn send_series(ec: &EvalConfig, tx: &Sender<Message>, s: Series, expr: &Expr) -> Result<()> {
    let mut message = Message::Series(Box::new(s));
    let mut logged = false;
    loop {
        match tx.send_timeout(message, Duration::from_millis(100)) {
            Ok(()) => return Ok(()),
            Err(SendTimeoutError::Disconnected(_)) => return Err(anyhow!("the series aren't needed anymore")),
            Err(SendTimeoutError::Timeout(m)) => message = m,
        }
        if ec.deadline.exceeded() && !logged {
            logged = true;
            errorf!(
                "reached timeout when processing the {} (full query: {}), it can be due to the amount of storageNodes configured in vmselect is more than vmselect\u{2019}s available CPU count \
                 or vmselect is heavy loaded. Consider adding resources or increasing `-search.maxQueryDuration` or `timeout` parameter in the query.",
                expr,
                ec.original_query
            );
        }
        if let Some(err) = ec.deadline.err() {
            return Err(err);
        }
    }
}
