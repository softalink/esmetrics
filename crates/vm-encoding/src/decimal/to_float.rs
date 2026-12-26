//! Conversion of decimal arrays to floats.
use super::pow10::pow10;
use super::{is_special_value, special_to_float};
use crate::fastnum;

/// How to apply the exponent. Used as a const generic parameter.
mod scale {
    pub const NONE: u8 = 0;
    pub const MUL: u8 = 1;
    pub const DIV: u8 = 2;
}

/// Appends `v*10^e` to `dst` for each `v` in `va`.
pub fn append_decimal_to_float(dst: &mut Vec<f64>, va: &[i64], e: i16) {
    let start = dst.len();
    dst.resize(start + va.len(), 0.0);
    decimals_to_floats(&mut dst[start..], va, e);
}

/// Fills `dst` with `v*10^e` for each `v` in `va`. Panics if the lengths differ.
pub fn decimals_to_floats(dst: &mut [f64], va: &[i64], e: i16) {
    assert_eq!(dst.len(), va.len(), "BUG: dst and va must have the same length");
    if fastnum::is_int64_zeros(va) {
        dst.fill(0.0);
        return;
    }
    match e {
        0 => convert::<{ scale::NONE }>(dst, va, 1.0),
        // Increase conversion precision for negative exponents by dividing by e10.
        ..0 => convert::<{ scale::DIV }>(dst, va, pow10(-i32::from(e))),
        1.. => convert::<{ scale::MUL }>(dst, va, pow10(i32::from(e))),
    }
}

fn convert<const SCALE: u8>(dst: &mut [f64], va: &[i64], e10: f64) {
    #[cfg(target_arch = "x86_64")]
    if crate::simd::has_avx2() {
        // SAFETY: the required CPU features have been detected.
        let done = unsafe { avx2::convert::<SCALE>(dst, va, e10) };
        return convert_scalar::<SCALE>(&mut dst[done..], &va[done..], e10);
    }
    convert_scalar::<SCALE>(dst, va, e10);
}

fn convert_scalar<const SCALE: u8>(dst: &mut [f64], va: &[i64], e10: f64) {
    for (f, &v) in dst.iter_mut().zip(va) {
        *f = if is_special_value(v) {
            special_to_float(v)
        } else {
            match SCALE {
                scale::NONE => v as f64,
                scale::MUL => v as f64 * e10,
                _ => v as f64 / e10,
            }
        };
    }
}

#[cfg(target_arch = "x86_64")]
mod avx2 {
    use std::arch::x86_64::*;

    use super::scale;
    use crate::decimal::{V_MAX, V_MIN, is_special_value, special_to_float};

    /// Converts signed 64-bit integers to floats with the same rounding as `as f64`.
    #[target_feature(enable = "avx2")]
    #[inline]
    fn to_f64(v: __m256i) -> __m256d {
        // Put the lower and the upper 32 bits into mantissas of 2^52 and 2^84. The upper bits are biased by 2^31,
        // so they become unsigned. Only the last addition rounds, since the subtraction is exact.
        let low = _mm256_blend_epi32::<0b1010_1010>(v, _mm256_set1_epi64x(0x4330_0000_0000_0000)); // 2^52
        let high = _mm256_xor_si256(_mm256_srli_epi64::<32>(v), _mm256_set1_epi64x(0x4530_0000_8000_0000)); // 2^84 + 2^63
        let bias = _mm256_castsi256_pd(_mm256_set1_epi64x(0x4530_0000_8010_0000)); // 2^84 + 2^63 + 2^52
        _mm256_add_pd(_mm256_sub_pd(_mm256_castsi256_pd(high), bias), _mm256_castsi256_pd(low))
    }

    /// Converts the leading part of `va` and returns the number of converted items.
    #[target_feature(enable = "avx2")]
    pub(super) fn convert<const SCALE: u8>(dst: &mut [f64], va: &[i64], e10: f64) -> usize {
        let e10 = _mm256_set1_pd(e10);
        let (max, min) = (_mm256_set1_epi64x(V_MAX), _mm256_set1_epi64x(V_MIN));
        let (dst, _) = dst.as_chunks_mut::<4>();
        let (va, _) = va.as_chunks::<4>();
        for (out, items) in dst.iter_mut().zip(va) {
            // SAFETY: `items` holds 32 bytes; unaligned loads are allowed.
            let v = unsafe { _mm256_loadu_si256(items.as_ptr().cast()) };
            let f = to_f64(v);
            let f = match SCALE {
                scale::NONE => f,
                scale::MUL => _mm256_mul_pd(f, e10),
                _ => _mm256_div_pd(f, e10),
            };
            // SAFETY: `out` holds 32 bytes; unaligned stores are allowed.
            unsafe { _mm256_storeu_pd(out.as_mut_ptr(), f) };
            let special = _mm256_or_si256(_mm256_cmpgt_epi64(v, max), _mm256_cmpgt_epi64(min, v));
            if _mm256_testz_si256(special, special) == 0 {
                for (f, &v) in out.iter_mut().zip(items) {
                    if is_special_value(v) {
                        *f = special_to_float(v);
                    }
                }
            }
        }
        4 * va.len().min(dst.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decimal::{V_INF_NEG, V_INF_POS, V_MAX, V_MIN, V_STALE_NAN};
    use crate::go_rand::Rand;

    #[test]
    fn dispatched_and_scalar_paths_agree() {
        let extremes = [V_INF_POS, V_INF_NEG, V_STALE_NAN, V_MAX, V_MIN, 0, 1, -1, (1 << 53) + 1, -(1 << 53) - 1];
        let mut r = Rand::new(1);
        for round in 0..3000 {
            let n = r.int63n(40) as usize;
            let va: Vec<i64> = (0..n)
                .map(|_| match r.int63n(10) {
                    0 if round % 2 == 0 => extremes[r.int63n(extremes.len() as i64) as usize],
                    _ => (r.int63() >> r.int63n(63)) * (1 - 2 * r.int63n(2)),
                })
                .collect();
            let e10 = pow10(r.int63n(320) as i32);
            check::<{ scale::NONE }>(&va, e10);
            check::<{ scale::MUL }>(&va, e10);
            check::<{ scale::DIV }>(&va, e10);
        }
    }

    fn check<const SCALE: u8>(va: &[i64], e10: f64) {
        let (mut a, mut b) = (vec![0.0; va.len()], vec![0.0; va.len()]);
        convert::<SCALE>(&mut a, va, e10);
        convert_scalar::<SCALE>(&mut b, va, e10);
        let bits = |a: &[f64]| a.iter().map(|f| f.to_bits()).collect::<Vec<_>>();
        assert_eq!(bits(&a), bits(&b), "va={va:?}, e10={e10}, scale={SCALE}");
    }
}
