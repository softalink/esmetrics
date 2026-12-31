//! Histograms with `vmrange` buckets, see `metrics/histogram.go`.
use std::fmt::Write;
use std::sync::LazyLock;

use parking_lot::Mutex;

use super::{add_tag, split_metric_name, write_float_or_int};
use crate::gofmt::format_e3;

const E10_MIN: i32 = -9;
const E10_MAX: i32 = 18;
const BUCKETS_PER_DECIMAL: usize = 18;
const DECIMAL_BUCKETS_COUNT: usize = (E10_MAX - E10_MIN) as usize;
const BUCKETS_COUNT: usize = DECIMAL_BUCKETS_COUNT * BUCKETS_PER_DECIMAL;

static BUCKET_RANGES: LazyLock<Vec<String>> = LazyLock::new(|| {
    let multiplier = 10f64.powf(1.0 / BUCKETS_PER_DECIMAL as f64);
    let mut v = 10f64.powi(E10_MIN);
    // powi may be off by an ulp, while Go's Pow10 is table-based and exact.
    v = format!("1e{E10_MIN}").parse().unwrap_or(v);
    let mut start = format_e3(v);
    (0..BUCKETS_COUNT)
        .map(|_| {
            v *= multiplier;
            let end = format_e3(v);
            let range = format!("{start}...{end}");
            start = end;
            range
        })
        .collect()
});

#[derive(Default)]
struct State {
    decimal_buckets: [Option<Box<[u64; BUCKETS_PER_DECIMAL]>>; DECIMAL_BUCKETS_COUNT],
    lower: u64,
    upper: u64,
    sum: f64,
}

impl State {
    fn visit(&self, f: &mut dyn FnMut(&str, u64)) {
        if self.lower > 0 {
            f("0...1.000e-09", self.lower);
        }
        for (i, db) in self.decimal_buckets.iter().enumerate() {
            let Some(db) = db else { continue };
            for (offset, &count) in db.iter().enumerate().filter(|(_, c)| **c > 0) {
                f(&BUCKET_RANGES[i * BUCKETS_PER_DECIMAL + offset], count);
            }
        }
        if self.upper > 0 {
            f("1.000e+18...+Inf", self.upper);
        }
    }
}

/// A histogram for non-negative values with automatically created buckets.
#[derive(Default)]
pub struct Histogram(Mutex<State>);

impl Histogram {
    pub fn new() -> Self {
        Self::default()
    }

    /// Resets the histogram.
    pub fn reset(&self) {
        *self.0.lock() = State::default();
    }

    /// Adds `v`. Negative values and NaNs are ignored.
    pub fn update(&self, v: f64) {
        if v.is_nan() || v < 0.0 {
            return;
        }
        let bucket_idx = (v.log10() - f64::from(E10_MIN)) * BUCKETS_PER_DECIMAL as f64;
        let mut s = self.0.lock();
        s.sum += v;
        if bucket_idx < 0.0 {
            s.lower += 1;
        } else if bucket_idx >= BUCKETS_COUNT as f64 {
            s.upper += 1;
        } else {
            let mut idx = bucket_idx as usize;
            // 10^n values must go to the lower bucket, as with `le`-based histograms.
            if bucket_idx == idx as f64 && idx > 0 {
                idx -= 1;
            }
            let db = s.decimal_buckets[idx / BUCKETS_PER_DECIMAL].get_or_insert_default();
            db[idx % BUCKETS_PER_DECIMAL] += 1;
        }
    }

    /// Adds the seconds elapsed since `start_nanos`, a [`crate::clock::monotonic_nanos`] reading,
    /// so that steps of the wall clock don't count, as with Go's `time.Since`.
    pub fn update_duration(&self, start_nanos: i64) {
        self.update((crate::clock::monotonic_nanos() - start_nanos) as f64 / 1e9);
    }

    /// Adds the contents of `src` to `self`.
    pub fn merge(&self, src: &Histogram) {
        // `src` is copied first, so that two locks are never held at once.
        let (buckets, lower, upper, sum) = {
            let s = src.0.lock();
            (s.decimal_buckets.clone(), s.lower, s.upper, s.sum)
        };
        let mut s = self.0.lock();
        s.lower += lower;
        s.upper += upper;
        s.sum += sum;
        for (dst, src) in s.decimal_buckets.iter_mut().zip(buckets) {
            let Some(src) = src else { continue };
            for (d, v) in dst.get_or_insert_default().iter_mut().zip(src.iter()) {
                *d += v;
            }
        }
    }

    /// Calls `f` with `<start>...<end>` and the count of every non-empty bucket.
    /// The lower bound is excluded from the bucket, the upper bound is included.
    pub fn visit_non_zero_buckets(&self, mut f: impl FnMut(&str, u64)) {
        self.0.lock().visit(&mut f);
    }

    pub(super) fn marshal_to(&self, prefix: &str, out: &mut String) {
        let mut total = 0;
        let s = self.0.lock();
        s.visit(&mut |vmrange, count| {
            let metric = add_tag(prefix, &format!("vmrange=\"{vmrange}\""));
            let (name, labels) = split_metric_name(&metric);
            // Writing to a String cannot fail.
            let _ = writeln!(out, "{name}_bucket{labels} {count}");
            total += count;
        });
        if total == 0 {
            return;
        }
        let (name, labels) = split_metric_name(prefix);
        let _ = write!(out, "{name}_sum{labels} ");
        write_float_or_int(out, s.sum);
        let _ = writeln!(out, "{name}_count{labels} {total}");
    }
}
