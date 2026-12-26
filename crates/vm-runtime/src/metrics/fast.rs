//! A port of `github.com/valyala/histogram.Fast`: quantiles over a reservoir sample.
const MAX_SAMPLES: usize = 1000;

/// Fast approximate histogram. Results are repeatable for the same sequence of updates.
pub struct Fast {
    max: f64,
    min: f64,
    count: u64,
    a: Vec<f64>,
    rng: u32,
}

impl Default for Fast {
    fn default() -> Self {
        Self::new()
    }
}

impl Fast {
    pub fn new() -> Self {
        Self { max: f64::NEG_INFINITY, min: f64::INFINITY, count: 0, a: Vec::new(), rng: 1 }
    }

    pub fn reset(&mut self) {
        let mut a = std::mem::take(&mut self.a);
        // Keep the buffer only if it was used since the previous reset.
        if a.is_empty() {
            a = Vec::new();
        }
        a.clear();
        *self = Self { a, ..Self::new() };
    }

    pub fn update(&mut self, v: f64) {
        if v > self.max {
            self.max = v;
        }
        if v < self.min {
            self.min = v;
        }
        self.count += 1;
        if self.a.len() < MAX_SAMPLES {
            self.a.push(v);
            return;
        }
        // xorshift32
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 17;
        self.rng ^= self.rng << 5;
        let n = ((u64::from(self.rng) * u64::from(self.count as u32)) >> 32) as usize;
        if n < self.a.len() {
            self.a[n] = v;
        }
    }

    /// Returns the value of every quantile in `phis`; NaN if the histogram is empty.
    pub fn quantiles(&self, phis: &[f64]) -> Vec<f64> {
        let mut sorted = self.a.clone();
        sorted.sort_by(f64::total_cmp);
        phis.iter().map(|&phi| self.quantile_of(&sorted, phi)).collect()
    }

    pub fn quantile(&self, phi: f64) -> f64 {
        self.quantiles(&[phi])[0]
    }

    fn quantile_of(&self, sorted: &[f64], phi: f64) -> f64 {
        if sorted.is_empty() || phi.is_nan() {
            return f64::NAN;
        }
        if phi <= 0.0 {
            return self.min;
        }
        if phi >= 1.0 {
            return self.max;
        }
        let idx = (phi * (sorted.len() - 1) as f64 + 0.5) as usize;
        sorted[idx.min(sorted.len() - 1)]
    }
}
