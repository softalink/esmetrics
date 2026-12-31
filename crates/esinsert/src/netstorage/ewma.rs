//! `emwa.go`: a moving average. The Go code was copied from <https://github.com/VividCortex/ewma>,
//! Copyright (c) 2013 VividCortex, MIT License, see THIRD_PARTY_LICENSES.txt.

/// The average isn't ready until it has got this many samples. Their mean is its initial value.
const WARMUP_SAMPLES: u8 = 10;

/// The exponentially weighted moving average of a series of numbers.
pub(super) struct VariableEwma {
    /// The multiplier factor by which the previous samples decay.
    decay: f64,
    value: f64,
    /// The number of samples added to this instance.
    count: u8,
}

impl VariableEwma {
    pub(super) fn new(age: f64) -> Self {
        Self { decay: 2.0 / (age + 1.0), value: 0.0, count: 0 }
    }

    /// Adds a value to the series and updates the moving average.
    pub(super) fn add(&mut self, value: f64) {
        if self.count < WARMUP_SAMPLES {
            self.count += 1;
            self.value += value;
            return;
        }
        if self.count == WARMUP_SAMPLES {
            self.count += 1;
            self.value /= f64::from(WARMUP_SAMPLES);
        }
        self.value = value * self.decay + self.value * (1.0 - self.decay);
    }

    /// Returns the current value of the average, or 0 if the series hasn't warmed up yet.
    pub(super) fn value(&self) -> f64 {
        if self.count <= WARMUP_SAMPLES { 0.0 } else { self.value }
    }

    #[cfg(test)]
    pub(super) fn set(&mut self, value: f64) {
        self.value = value;
        self.count = self.count.max(WARMUP_SAMPLES + 1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn warms_up() {
        let mut e = VariableEwma::new(180.0);
        for i in 1..=10 {
            e.add(f64::from(i));
            assert_eq!(e.value(), 0.0);
        }
        // The mean of the first samples is 5.5.
        e.add(5.5);
        assert!((e.value() - 5.5).abs() < 1e-12, "{}", e.value());
        e.add(5.5 + 181.0);
        assert!((e.value() - 7.5).abs() < 1e-12, "{}", e.value());
        e.set(3.0);
        assert_eq!(e.value(), 3.0);
    }
}
