//! Merging cached and freshly calculated series (`mergeSeries` of `rollup_result_cache.go`).
use std::collections::HashMap;

use esm_runtime::panicf;
use esm_runtime::querytracer::Tracer;

use crate::promql::eval_config::EvalConfig;
use crate::promql::timeseries::{Timeseries, marshal_metric_name_sorted};
use crate::storage::timestamp_to_human_readable_format;

/// Concatenates the series of `a`, covering `[ec.start .. b_start - ec.step]`, with the ones of
/// `b`, covering `[b_start .. ec.end]`. Returns `None` if a side has duplicate series.
pub fn merge_series(
    qt: &Tracer,
    a: Vec<Timeseries>,
    mut b: Vec<Timeseries>,
    b_start: i64,
    ec: &EvalConfig,
) -> Option<Vec<Timeseries>> {
    let qt = if qt.enabled() {
        qt.new_child(format_args!(
            "merge series on time range [{}..{}] with step={}ms; len(a)={}, len(b)={}, bStart={}",
            timestamp_to_human_readable_format(ec.start),
            timestamp_to_human_readable_format(ec.end),
            ec.step,
            a.len(),
            b.len(),
            timestamp_to_human_readable_format(b_start)
        ))
    } else {
        qt.clone()
    };

    let shared = ec.get_shared_timestamps();
    let i = shared.partition_point(|&t| t < b_start);
    let (a_timestamps, b_timestamps) = shared.split_at(i);

    if b_timestamps.len() == shared.len() {
        // Nothing to merge - just return b to the caller.
        for ts in &mut b {
            if *ts.timestamps != *b_timestamps {
                panicf!(
                    "BUG: invalid timestamps in b series {}; got {:?}; want {:?}",
                    ts.metric_name,
                    ts.timestamps,
                    b_timestamps
                );
            }
            ts.timestamps = shared.clone();
        }
        qt.done();
        return Some(b);
    }

    let mut key = Vec::new();
    let mut m_a: HashMap<Vec<u8>, usize> = HashMap::with_capacity(a.len());
    let mut a: Vec<Option<Timeseries>> = a.into_iter().map(Some).collect();
    for (i, ts) in a.iter_mut().flatten().enumerate() {
        if *ts.timestamps != *a_timestamps {
            panicf!(
                "BUG: invalid timestamps in a series {}; got {:?}; want {:?}",
                ts.metric_name,
                ts.timestamps,
                a_timestamps
            );
        }
        key.clear();
        marshal_metric_name_sorted(&mut key, &mut ts.metric_name);
        if m_a.insert(key.clone(), i).is_some() {
            qt.printf(format_args!("cannot merge series because a series contain duplicate {}", ts.metric_name));
            qt.done();
            return None;
        }
    }

    let mut m_b = std::collections::HashSet::with_capacity(b.len());
    let mut rvs = Vec::with_capacity(a.len());
    for mut ts in b {
        if *ts.timestamps != *b_timestamps {
            panicf!(
                "BUG: invalid timestamps for b series {}; got {:?}; want {:?}",
                ts.metric_name,
                ts.timestamps,
                b_timestamps
            );
        }
        key.clear();
        marshal_metric_name_sorted(&mut key, &mut ts.metric_name);
        if !m_b.insert(key.clone()) {
            qt.printf(format_args!("cannot merge series because b series contain duplicate {}", ts.metric_name));
            qt.done();
            return None;
        }
        let mut values = match m_a.remove(&key).and_then(|i| a[i].take()) {
            Some(ts_a) => ts_a.values,
            None => vec![f64::NAN; a_timestamps.len()],
        };
        values.reserve(b_timestamps.len());
        values.extend_from_slice(&ts.values);
        ts.values = values;
        ts.timestamps = shared.clone();
        rvs.push(ts);
    }

    // Copy the remaining series of a.
    for mut ts in a.into_iter().flatten() {
        ts.values.resize(shared.len(), f64::NAN);
        ts.timestamps = shared.clone();
        rvs.push(ts);
    }
    qt.printf(format_args!("resulting series={}", rvs.len()));
    qt.done();
    Some(rvs)
}

#[cfg(test)]
#[path = "rollup_result_merge_tests.rs"]
mod tests;
