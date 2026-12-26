//! `min_over_time` and `max_over_time`.
//!
//! The obvious loop compiles to a chain of `minsd`/`maxsd` where every sample waits for the
//! previous one, so windows with many samples cost more CPU than in Go. The samples are spread
//! over independent lanes instead, which also get vectorized.

use super::RollupFuncArg;

const LANES: usize = 8;

/// Returns bit for bit what a loop over `values` does, which starts with the first value and
/// replaces it by every following `v` with `is_better(v, best)`.
#[inline]
fn extremum(values: &[f64], is_better: impl Fn(f64, f64) -> bool + Copy) -> f64 {
    let Some(&first) = values.first() else { return f64::NAN };
    // The lanes cost more than they save on short windows.
    if values.len() < 2 * LANES {
        let mut best = first;
        for &v in values {
            if is_better(v, best) {
                best = v;
            }
        }
        return best;
    }
    extremum_in_lanes(first, values, is_better)
}

/// Kept out of line, so it doesn't slow down the loop over the windows of the short ones.
#[inline(never)]
fn extremum_in_lanes(first: f64, values: &[f64], is_better: impl Fn(f64, f64) -> bool) -> f64 {
    // Nothing is better than NaN, while the NaNs after the first value are skipped.
    if first.is_nan() {
        return first;
    }
    let pick = |best: f64, v: f64| if is_better(v, best) { v } else { best };
    let mut lanes = [first; LANES];
    let (chunks, rest) = values.as_chunks::<LANES>();
    for chunk in chunks {
        for (best, &v) in lanes.iter_mut().zip(chunk) {
            *best = pick(*best, v);
        }
    }
    let best = lanes.into_iter().chain(rest.iter().copied()).fold(first, pick);
    // Zero is the only result with two encodings: the sequential loop keeps the first zero.
    if best == 0.0 {
        return values.iter().copied().find(|&v| v == 0.0).unwrap_or(best);
    }
    best
}

#[inline]
pub(super) fn rollup_min(rfa: &mut RollupFuncArg) -> f64 {
    extremum(rfa.values, |v, min| v < min)
}

#[inline]
pub(super) fn rollup_max(rfa: &mut RollupFuncArg) -> f64 {
    extremum(rfa.values, |v, max| v > max)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sequential(values: &[f64], is_better: impl Fn(f64, f64) -> bool) -> f64 {
        let Some((&first, rest)) = values.split_first() else { return f64::NAN };
        rest.iter().fold(first, |best, &v| if is_better(v, best) { v } else { best })
    }

    #[test]
    fn extrema_match_the_sequential_loop() {
        let other_nan = f64::from_bits(0x7ff0_0000_0000_0002);
        let samples = [0.0, -0.0, 1.0, -1.0, 2.5, f64::INFINITY, f64::NEG_INFINITY, f64::NAN, other_nan];
        let mut state = 1u64;
        let mut random = move |n: usize| {
            state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            (state >> 33) as usize % n
        };
        for i in 0..200_000 {
            // Few distinct samples, so ties and signed zeros are common.
            let kinds = 2 + random(samples.len() - 1);
            let offset = i % samples.len();
            let values: Vec<f64> = (0..random(40)).map(|_| samples[(offset + random(kinds)) % samples.len()]).collect();
            let bits = f64::to_bits;
            assert_eq!(bits(extremum(&values, |v, m| v < m)), bits(sequential(&values, |v, m| v < m)), "{values:?}");
            assert_eq!(bits(extremum(&values, |v, m| v > m)), bits(sequential(&values, |v, m| v > m)), "{values:?}");
        }
    }
}
