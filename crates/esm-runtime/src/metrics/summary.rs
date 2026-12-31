//! Summaries over a sliding window, see `metrics/summary.go`.
use std::collections::BTreeMap;
use std::fmt::Write;
use std::sync::{Arc, LazyLock, Weak};
use std::time::Duration;

use parking_lot::Mutex;

use super::{Fast, split_metric_name, write_float_or_int};

pub(super) const DEFAULT_WINDOW: Duration = Duration::from_secs(5 * 60);
pub(super) const DEFAULT_QUANTILES: [f64; 5] = [0.5, 0.9, 0.97, 0.99, 1.0];

struct State {
    curr: Fast,
    next: Fast,
    quantile_values: Vec<f64>,
    sum: f64,
    count: u64,
}

/// Quantiles, sum and count of the values seen during the last window.
pub struct Summary {
    pub(super) window: Duration,
    pub(super) quantiles: Vec<f64>,
    state: Mutex<State>,
}

static SUMMARIES: LazyLock<Mutex<BTreeMap<Duration, Vec<Weak<Summary>>>>> = LazyLock::new(Default::default);

impl Summary {
    pub(super) fn register(window: Duration, quantiles: &[f64]) -> Arc<Self> {
        for &q in quantiles {
            assert!((0.0..=1.0).contains(&q), "BUG: quantile must be in the range [0..1]; got {q}");
        }
        let state = State {
            curr: Fast::new(),
            next: Fast::new(),
            quantile_values: vec![f64::NAN; quantiles.len()],
            sum: 0.0,
            count: 0,
        };
        let sm = Arc::new(Self { window, quantiles: quantiles.to_vec(), state: Mutex::new(state) });
        let mut summaries = SUMMARIES.lock();
        let start = !summaries.contains_key(&window);
        summaries.entry(window).or_default().push(Arc::downgrade(&sm));
        if start {
            std::thread::spawn(move || swap_cron(window));
        }
        sm
    }

    /// Adds a value.
    pub fn update(&self, v: f64) {
        let mut s = self.state.lock();
        s.curr.update(v);
        s.next.update(v);
        s.sum += v;
        s.count += 1;
    }

    /// Adds the seconds elapsed since `start_nanos`, a [`crate::clock::monotonic_nanos`] reading,
    /// so that steps of the wall clock don't count, as with Go's `time.Since`.
    pub fn update_duration(&self, start_nanos: i64) {
        self.update((crate::clock::monotonic_nanos() - start_nanos) as f64 / 1e9);
    }

    pub(super) fn update_quantiles(&self) {
        let mut s = self.state.lock();
        s.quantile_values = s.curr.quantiles(&self.quantiles);
    }

    pub(super) fn marshal_to(&self, prefix: &str, out: &mut String) {
        let (sum, count) = {
            let s = self.state.lock();
            (s.sum, s.count)
        };
        if count > 0 {
            let (name, labels) = split_metric_name(prefix);
            // Writing to a String cannot fail.
            let _ = write!(out, "{name}_sum{labels} ");
            write_float_or_int(out, sum);
            let _ = writeln!(out, "{name}_count{labels} {count}");
        }
    }

    pub(super) fn marshal_quantile(&self, idx: usize, prefix: &str, out: &mut String) {
        let v = self.state.lock().quantile_values[idx];
        if !v.is_nan() {
            let _ = writeln!(out, "{prefix} {}", crate::gofmt::format_g(v));
        }
    }
}

fn swap_cron(window: Duration) {
    loop {
        crate::clock::sleep(window / 2);
        let mut summaries = SUMMARIES.lock();
        let Some(list) = summaries.get_mut(&window) else { continue };
        list.retain(|weak| {
            let Some(sm) = weak.upgrade() else { return false };
            let s = &mut *sm.state.lock();
            std::mem::swap(&mut s.curr, &mut s.next);
            s.next.reset();
            true
        });
    }
}
