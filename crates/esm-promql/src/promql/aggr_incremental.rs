//! Aggregation of series as workers produce them, without keeping them all in memory
//! (`aggr_incremental.go`).
use std::sync::Arc;

use esm_util::atomicutil::CachePadded;
use metricsql::AggrFuncExpr;
use parking_lot::Mutex;

use crate::gocompat::math::pow;
use crate::promql::aggr::{Groups, remove_group_tags};
use crate::promql::timeseries::{Timeseries, marshal_metric_name_sorted};
use crate::storage::MetricName;

/// The state of an output group.
pub struct IncrementalAggrContext {
    ts: Timeseries,
    /// Per-point counts.
    values: Vec<f64>,
}

/// The implementation of an incremental aggregate function.
pub struct IncrementalAggrFuncCallbacks {
    update: fn(&mut IncrementalAggrContext, &[f64]),
    merge: fn(&mut IncrementalAggrContext, &IncrementalAggrContext),
    finalize: fn(&mut IncrementalAggrContext),
    keep_original: bool,
}

macro_rules! callbacks {
    ($update:ident, $merge:ident, $finalize:ident) => {
        &IncrementalAggrFuncCallbacks { update: $update, merge: $merge, finalize: $finalize, keep_original: false }
    };
}

/// Returns the callbacks of the aggregate function, if it can be calculated incrementally.
pub fn get_incremental_aggr_func_callbacks(name: &str) -> Option<&'static IncrementalAggrFuncCallbacks> {
    Some(match name.to_lowercase().as_str() {
        "sum" => callbacks!(update_sum, merge_sum, finalize_common),
        "min" => callbacks!(update_min, merge_min, finalize_common),
        "max" => callbacks!(update_max, merge_max, finalize_common),
        "avg" => callbacks!(update_avg, merge_avg, finalize_avg),
        "count" => callbacks!(update_count, merge_count, finalize_count),
        "sum2" => callbacks!(update_sum2, merge_sum, finalize_common),
        "geomean" => callbacks!(update_geomean, merge_geomean, finalize_geomean),
        "any" => &IncrementalAggrFuncCallbacks {
            update: update_any,
            merge: merge_any,
            finalize: finalize_common,
            keep_original: true,
        },
        "group" => callbacks!(update_count, merge_count, finalize_group),
        _ => return None,
    })
}

#[derive(Default)]
struct Worker {
    groups: Groups<IncrementalAggrContext>,
    /// The buffer for the key of the group of a series.
    key: Vec<u8>,
}

type WorkerGroups = CachePadded<Mutex<Worker>>;

/// The state of one incremental aggregation.
pub struct IncrementalAggrFuncContext<'a> {
    ae: &'a AggrFuncExpr,
    by_worker: Vec<WorkerGroups>,
    callbacks: &'static IncrementalAggrFuncCallbacks,
}

impl<'a> IncrementalAggrFuncContext<'a> {
    /// `workers` is the number of workers which call [`Self::update_timeseries`].
    pub fn new(ae: &'a AggrFuncExpr, callbacks: &'static IncrementalAggrFuncCallbacks, workers: usize) -> Self {
        let by_worker = (0..workers).map(|_| CachePadded(Mutex::new(Worker::default()))).collect();
        Self { ae, by_worker, callbacks }
    }

    /// The aggregate being calculated.
    pub fn expr(&self) -> &'a AggrFuncExpr {
        self.ae
    }

    /// Adds `ts` to the aggregate. The name of `ts` may be modified.
    ///
    /// Each worker must use its own `worker_id`, so the lock is uncontended.
    pub fn update_timeseries(&self, ts: &mut Timeseries, worker_id: usize) {
        let keep_original = self.callbacks.keep_original;
        let mut copy = MetricName::default();
        let mn = if keep_original {
            copy.copy_from(&ts.metric_name);
            &mut copy
        } else {
            &mut ts.metric_name
        };
        remove_group_tags(mn, &self.ae.modifier);
        let mut worker = self.by_worker[worker_id].0.lock();
        let Worker { groups: m, key } = &mut *worker;
        key.clear();
        marshal_metric_name_sorted(key, mn);

        let i = match m.position(key) {
            Some(i) => i,
            None => {
                if self.ae.limit > 0 && m.len() >= self.ae.limit as usize {
                    return;
                }
                let points = ts.values.len();
                let ts_aggr = Timeseries {
                    metric_name: ts.metric_name.clone(),
                    values: vec![0.0; points],
                    timestamps: Arc::clone(&ts.timestamps),
                };
                m.insert(key, IncrementalAggrContext { ts: ts_aggr, values: vec![0.0; points] })
            }
        };
        (self.callbacks.update)(&mut m.groups[i], &ts.values);
    }

    /// Merges the per-worker groups, returns the result and resets the state.
    pub fn finalize_timeseries(&self) -> Vec<Timeseries> {
        let mut global: Groups<IncrementalAggrContext> = Groups::default();
        for worker in &self.by_worker {
            let m = std::mem::take(&mut worker.0.lock().groups);
            for (key, iac) in m.keys.into_iter().zip(m.groups) {
                match global.position(&key) {
                    Some(i) => (self.callbacks.merge)(&mut global.groups[i], &iac),
                    None => {
                        if self.ae.limit > 0 && global.len() >= self.ae.limit as usize {
                            continue;
                        }
                        global.insert(&key, iac);
                    }
                }
            }
        }
        global
            .groups
            .into_iter()
            .map(|mut iac| {
                (self.callbacks.finalize)(&mut iac);
                iac.ts
            })
            .collect()
    }
}

/// Folds `values` into `iac`: the first non-NaN value of a point is stored as `init(v)`
/// and the following ones are passed to `fold`.
#[inline]
fn update_with(
    iac: &mut IncrementalAggrContext,
    values: &[f64],
    init: impl Fn(f64) -> f64,
    fold: impl Fn(&mut f64, &mut f64, f64),
) {
    let n = values.len();
    let dst = &mut iac.ts.values[..n];
    let counts = &mut iac.values[..n];
    for ((&v, dst), count) in values.iter().zip(dst).zip(counts) {
        if v.is_nan() {
            continue;
        }
        if *count == 0.0 {
            *dst = init(v);
            *count = 1.0;
            continue;
        }
        fold(dst, count, v);
    }
}

/// Merges `src` into `dst`: `fold` gets the destination value and count, and the source ones.
#[inline]
fn merge_with(
    dst: &mut IncrementalAggrContext,
    src: &IncrementalAggrContext,
    first_count: impl Fn(f64) -> f64,
    fold: impl Fn(&mut f64, &mut f64, f64, f64),
) {
    let n = src.ts.values.len();
    let dst_values = &mut dst.ts.values[..n];
    let dst_counts = &mut dst.values[..n];
    let src_counts = &src.values[..n];
    for (i, &v) in src.ts.values.iter().enumerate() {
        if src_counts[i] == 0.0 {
            continue;
        }
        if dst_counts[i] == 0.0 {
            dst_values[i] = v;
            dst_counts[i] = first_count(src_counts[i]);
            continue;
        }
        fold(&mut dst_values[i], &mut dst_counts[i], v, src_counts[i]);
    }
}

fn finalize_common(iac: &mut IncrementalAggrContext) {
    for (dst, &count) in iac.ts.values.iter_mut().zip(&iac.values) {
        if count == 0.0 {
            *dst = f64::NAN;
        }
    }
}

fn update_sum(iac: &mut IncrementalAggrContext, values: &[f64]) {
    update_with(iac, values, |v| v, |dst, _, v| *dst += v);
}

fn merge_sum(dst: &mut IncrementalAggrContext, src: &IncrementalAggrContext) {
    merge_with(dst, src, |_| 1.0, |dst, _, v, _| *dst += v);
}

fn min_into(dst: &mut f64, v: f64) {
    if v < *dst {
        *dst = v;
    }
}

fn max_into(dst: &mut f64, v: f64) {
    if v > *dst {
        *dst = v;
    }
}

fn update_min(iac: &mut IncrementalAggrContext, values: &[f64]) {
    update_with(iac, values, |v| v, |dst, _, v| min_into(dst, v));
}

fn merge_min(dst: &mut IncrementalAggrContext, src: &IncrementalAggrContext) {
    merge_with(dst, src, |_| 1.0, |dst, _, v, _| min_into(dst, v));
}

fn update_max(iac: &mut IncrementalAggrContext, values: &[f64]) {
    update_with(iac, values, |v| v, |dst, _, v| max_into(dst, v));
}

fn merge_max(dst: &mut IncrementalAggrContext, src: &IncrementalAggrContext) {
    merge_with(dst, src, |_| 1.0, |dst, _, v, _| max_into(dst, v));
}

fn update_avg(iac: &mut IncrementalAggrContext, values: &[f64]) {
    update_with(
        iac,
        values,
        |v| v,
        |dst, count, v| {
            *dst += v;
            *count += 1.0;
        },
    );
}

fn merge_avg(dst: &mut IncrementalAggrContext, src: &IncrementalAggrContext) {
    merge_with(
        dst,
        src,
        |c| c,
        |dst, count, v, src_count| {
            *dst += v;
            *count += src_count;
        },
    );
}

fn finalize_avg(iac: &mut IncrementalAggrContext) {
    for (dst, &count) in iac.ts.values.iter_mut().zip(&iac.values) {
        if count == 0.0 {
            *dst = f64::NAN;
            continue;
        }
        *dst /= count;
    }
}

fn update_count(iac: &mut IncrementalAggrContext, values: &[f64]) {
    for (dst, v) in iac.ts.values[..values.len()].iter_mut().zip(values) {
        if !v.is_nan() {
            *dst += 1.0;
        }
    }
}

fn merge_count(dst: &mut IncrementalAggrContext, src: &IncrementalAggrContext) {
    for (dst, &v) in dst.ts.values[..src.ts.values.len()].iter_mut().zip(&src.ts.values) {
        *dst += v;
    }
}

fn finalize_count(iac: &mut IncrementalAggrContext) {
    for v in &mut iac.ts.values {
        if *v == 0.0 {
            *v = f64::NAN;
        }
    }
}

fn finalize_group(iac: &mut IncrementalAggrContext) {
    for v in &mut iac.ts.values {
        *v = if *v == 0.0 { f64::NAN } else { 1.0 };
    }
}

fn update_sum2(iac: &mut IncrementalAggrContext, values: &[f64]) {
    update_with(iac, values, |v| v * v, |dst, _, v| *dst += v * v);
}

fn update_geomean(iac: &mut IncrementalAggrContext, values: &[f64]) {
    update_with(
        iac,
        values,
        |v| v,
        |dst, count, v| {
            *dst *= v;
            *count += 1.0;
        },
    );
}

fn merge_geomean(dst: &mut IncrementalAggrContext, src: &IncrementalAggrContext) {
    merge_with(
        dst,
        src,
        |c| c,
        |dst, count, v, src_count| {
            *dst *= v;
            *count += src_count;
        },
    );
}

fn finalize_geomean(iac: &mut IncrementalAggrContext) {
    for (dst, &count) in iac.ts.values.iter_mut().zip(&iac.values) {
        *dst = if count == 0.0 { f64::NAN } else { pow(*dst, 1.0 / count) };
    }
}

fn update_any(iac: &mut IncrementalAggrContext, values: &[f64]) {
    if iac.values.first().is_some_and(|&c| c > 0.0) {
        return;
    }
    iac.values[..values.len()].fill(1.0);
    iac.ts.values.clear();
    iac.ts.values.extend_from_slice(values);
}

fn merge_any(dst: &mut IncrementalAggrContext, src: &IncrementalAggrContext) {
    if dst.values.first().is_some_and(|&c| c > 0.0) {
        return;
    }
    if let (Some(d), Some(&s)) = (dst.values.first_mut(), src.values.first()) {
        *d = s;
    }
    dst.ts.values.clone_from(&src.ts.values);
}

#[cfg(test)]
#[path = "aggr_incremental_tests.rs"]
mod tests;
