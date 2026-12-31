//! Port of `aggr_state.go`: aggregations of series, point by point.

use anyhow::{Result, anyhow, ensure};
use esm_runtime::gofmt;
use esm_runtime::metrics::Fast;

use super::series::go_int;

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Avg,
    AvgZero,
    Sum,
    Min,
    Max,
    Diff,
    Pow,
    Stddev,
    Count,
    Range,
    Multiply,
    First,
    Last,
}

enum State {
    Scalar {
        kind: Kind,
        /// The sum, extremum or product; the mean for stddev and the minimum for range.
        a: Vec<f64>,
        /// The sum of squared deviations for stddev and the maximum for range.
        b: Vec<f64>,
    },
    Percentile {
        phi: f64,
        hs: Vec<Fast>,
    },
}

pub(crate) struct AggrState {
    state: State,
    /// The non-NaN values per point.
    counts: Vec<usize>,
    series_total: usize,
}

impl AggrState {
    pub fn new(points_len: usize, func_name: &str) -> Result<Self> {
        let kind = match func_name.strip_suffix("Series").unwrap_or(func_name) {
            "average" | "avg" => Kind::Avg,
            "avg_zero" => Kind::AvgZero,
            "median" => return Ok(Self::percentile(points_len, 50.0)),
            "sum" | "total" => Kind::Sum,
            "min" => Kind::Min,
            "max" => Kind::Max,
            "diff" => Kind::Diff,
            "pow" => Kind::Pow,
            "stddev" => Kind::Stddev,
            "count" => Kind::Count,
            "range" | "rangeOf" => Kind::Range,
            "multiply" => Kind::Multiply,
            "first" => Kind::First,
            "last" | "current" => Kind::Last,
            _ => return Err(anyhow!("unsupported aggregate function {}", gofmt::quote(func_name))),
        };
        Ok(Self::scalar(points_len, kind))
    }

    fn scalar(points_len: usize, kind: Kind) -> Self {
        let b = if matches!(kind, Kind::Stddev | Kind::Range) { vec![0.0; points_len] } else { Vec::new() };
        Self {
            state: State::Scalar { kind, a: vec![0.0; points_len], b },
            counts: vec![0; points_len],
            series_total: 0,
        }
    }

    pub fn sum(points_len: usize) -> Self {
        Self::scalar(points_len, Kind::Sum)
    }

    pub fn percentile(points_len: usize, n: f64) -> Self {
        let hs = (0..points_len).map(|_| Fast::new()).collect();
        Self { state: State::Percentile { phi: n / 100.0, hs }, counts: vec![0; points_len], series_total: 0 }
    }

    pub fn update(&mut self, values: &[f64]) -> Result<()> {
        ensure!(
            values.len() == self.counts.len(),
            "BUG: unexpected number of points in values; got {}; want {}",
            values.len(),
            self.counts.len()
        );
        for (i, &v) in values.iter().enumerate() {
            if v.is_nan() {
                continue;
            }
            let count = &mut self.counts[i];
            *count += 1;
            let first = *count == 1;
            let (kind, a, b) = match &mut self.state {
                State::Percentile { hs, .. } => {
                    hs[i].update(v);
                    continue;
                }
                State::Scalar { kind, a, b } => (*kind, a, b),
            };
            let x = &mut a[i];
            match kind {
                Kind::Avg | Kind::AvgZero | Kind::Sum => *x += v,
                Kind::Min if first || v < *x => *x = v,
                Kind::Max if first || v > *x => *x = v,
                Kind::Min | Kind::Max | Kind::Count => {}
                Kind::Diff => *x = if first { v } else { *x - v },
                Kind::Pow => *x = if first { v } else { x.powf(v) },
                Kind::Multiply => *x = if first { v } else { *x * v },
                Kind::First => {
                    if first {
                        *x = v;
                    }
                }
                Kind::Last => *x = v,
                Kind::Stddev => {
                    // Welford's online algorithm.
                    let delta = v - *x;
                    *x += delta / *count as f64;
                    b[i] += delta * (v - *x);
                }
                Kind::Range => {
                    if first {
                        *x = v;
                        b[i] = v;
                    } else if v < *x {
                        *x = v;
                    } else if v > b[i] {
                        b[i] = v;
                    }
                }
            }
        }
        self.series_total += 1;
        Ok(())
    }

    pub fn finalize(&self, x_files_factor: f64) -> Vec<f64> {
        if let State::Scalar { kind: Kind::AvgZero, a, .. } = &self.state {
            let total = self.series_total as f64;
            return a.iter().map(|sum| if total > 0.0 { sum / total } else { f64::NAN }).collect();
        }
        let xff = go_int(x_files_factor * self.series_total as f64);
        self.counts
            .iter()
            .enumerate()
            .map(|(i, &count)| {
                if count == 0 || (count as i64) < xff {
                    return f64::NAN;
                }
                match &self.state {
                    State::Percentile { phi, hs } => hs[i].quantile(*phi),
                    State::Scalar { kind, a, b } => match kind {
                        Kind::Avg => a[i] / count as f64,
                        Kind::Stddev => (b[i] / count as f64).sqrt(),
                        Kind::Count => count as f64,
                        Kind::Range => b[i] - a[i],
                        _ => a[i],
                    },
                }
            })
            .collect()
    }
}
