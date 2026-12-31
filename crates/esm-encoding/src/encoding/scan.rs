//! Scans that pick the encoding for a block of items.
use crate::fastnum::all_int64_equal;
use crate::simd::multiversion;

/// Number of items checked between early exits.
const CHUNK: usize = 16;

/// Returns true if `a` contains only equal values.
pub(super) fn is_const(a: &[i64]) -> bool {
    a.first().is_some_and(|&v| all_int64_equal(a, v))
}

/// Returns true if `a` contains a counter with constant delta.
pub(super) fn is_delta_const(a: &[i64]) -> bool {
    match *a {
        [] | [_] => false,
        [_, _] => true,
        // The first two deltas decide for nearly all the arrays seen in practice.
        [x, y, z, ..] => z.wrapping_sub(y) == y.wrapping_sub(x) && is_delta_const_chunked(a, y.wrapping_sub(x)),
    }
}

multiversion! {
    fn is_delta_const_chunked(a: &[i64], delta: i64) -> bool = is_delta_const_portable;
}

#[inline(always)]
fn is_delta_const_portable(a: &[i64], delta: i64) -> bool {
    let (prev, next) = (&a[..a.len() - 1], &a[1..]);
    let (prev_chunks, prev_tail) = prev.as_chunks::<CHUNK>();
    let (next_chunks, next_tail) = next.as_chunks::<CHUNK>();
    prev_chunks
        .iter()
        .zip(next_chunks)
        .all(|(p, n)| p.iter().zip(n).fold(0, |acc, (&p, &n)| acc | (n.wrapping_sub(p) ^ delta)) == 0)
        && prev_tail.iter().zip(next_tail).all(|(&p, &n)| n.wrapping_sub(p) == delta)
}

multiversion! {
    /// Returns true if `a` contains gauge values, i.e. arbitrary changing values.
    ///
    /// It is OK if a few gauges aren't detected (i.e. detected as counters),
    /// since misdetected counters as gauges leads to worse compression ratio.
    pub(super) fn is_gauge(a: &[i64]) -> bool = is_gauge_portable;
}

#[inline(always)]
fn is_gauge_portable(a: &[i64]) -> bool {
    if a.len() < 2 {
        return false;
    }
    if a[0] < 0 {
        // Counter values cannot be negative.
        return true;
    }
    let (prev, next) = (&a[..a.len() - 1], &a[1..]);
    let mut resets = 0;
    for (p, n) in prev.chunks(CHUNK).zip(next.chunks(CHUNK)) {
        // The first item isn't negative, so the first negative item is always a decrease.
        let has_decrease = p.iter().zip(n).fold(false, |acc, (p, n)| acc | (n < p));
        if !has_decrease {
            continue;
        }
        for (&p, &n) in p.iter().zip(n) {
            if n >= p {
                continue;
            }
            if n < 0 || n > (p >> 3) {
                // Counter values cannot be negative, and a small decrease isn't a counter reset.
                return true;
            }
            resets += 1;
        }
    }
    // Counters have a few resets. Let it be a gauge if resets exceed len(a)/8.
    resets > 2 && resets > a.len() >> 3
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::go_rand::Rand;

    fn naive_is_gauge(a: &[i64]) -> bool {
        if a.len() < 2 {
            return false;
        }
        if a[0] < 0 {
            return true;
        }
        let mut resets = 0;
        for w in a.windows(2) {
            if w[1] < w[0] {
                if w[1] < 0 || w[1] > (w[0] >> 3) {
                    return true;
                }
                resets += 1;
            }
        }
        resets > 2 && resets > a.len() / 8
    }

    #[test]
    fn dispatched_and_portable_scans_agree_with_naive_ones() {
        let mut r = Rand::new(3);
        for round in 0..20_000 {
            let n = 1 + r.int63n(100) as usize;
            let step = r.int63n(5) - 1;
            let mut v = r.int63n(1000);
            let mut a: Vec<i64> = (0..n)
                .map(|_| {
                    // Counter resets
                    v = if round % 3 == 0 && r.int63n(6) == 0 { 0 } else { v + step.abs() * 40 };
                    v
                })
                .collect();
            if round % 2 == 0 {
                let i = r.int63n(n as i64) as usize;
                a[i] += r.int63n(5) - 2;
            }
            assert_eq!(is_const(&a), a.iter().all(|&x| x == a[0]), "{a:?}");
            let delta_const = n >= 2 && a.windows(2).all(|w| w[1] - w[0] == a[1] - a[0]);
            assert_eq!(is_delta_const(&a), delta_const, "{a:?}");
            if n >= 2 {
                assert_eq!(is_delta_const_portable(&a, a[1] - a[0]), delta_const, "{a:?}");
            }
            assert_eq!(is_gauge(&a), naive_is_gauge(&a), "{a:?}");
            assert_eq!(is_gauge_portable(&a), naive_is_gauge(&a), "{a:?}");
        }
    }

    #[test]
    fn delta_const_wraps_around() {
        assert!(is_delta_const(&[i64::MAX - 1, i64::MAX, i64::MIN, i64::MIN + 1]));
    }
}
