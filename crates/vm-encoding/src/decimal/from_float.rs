//! Conversion of float arrays to decimals with a common exponent.
use std::cell::RefCell;

use super::{DECIMAL_MULTIPLIERS, V_MAX, from_float, is_special_value, max_up_exponent};
use crate::fastnum;

thread_local! {
    /// Exponents of converted items.
    static EXPONENTS: RefCell<Vec<i16>> = const { RefCell::new(Vec::new()) };
}

/// Appends `v` to `dst` for each `v*10^e` in `src` and returns `e`.
///
/// It tries minimizing each appended item.
pub fn append_float_to_decimal(dst: &mut Vec<i64>, src: &[f64]) -> i16 {
    let start = dst.len();
    dst.resize(start + src.len(), 0);
    floats_to_decimals(&mut dst[start..], src)
}

/// Fills `dst` with `v` for each `v*10^e` in `src` and returns `e`. Panics if the lengths differ.
///
/// It tries minimizing each item in `dst`.
pub fn floats_to_decimals(dst: &mut [i64], src: &[f64]) -> i16 {
    assert_eq!(dst.len(), src.len(), "BUG: dst and src must have the same length");
    if fastnum::is_float64_zeros(src) {
        dst.fill(0);
        return 0;
    }
    #[cfg(target_arch = "x86_64")]
    if crate::simd::has_avx2() {
        // SAFETY: the required CPU features have been detected.
        if unsafe { avx2::convert_integers(dst, src) } {
            return 0;
        }
    }
    EXPONENTS.with_borrow_mut(|ea| {
        ea.resize(src.len(), 0);
        let ea = &mut ea[..src.len()];
        let has_special_values = convert(dst, ea, src);
        if has_special_values {
            return align_exponents_slow(dst, ea);
        }
        align_exponents(dst, ea).unwrap_or_else(|| align_exponents_slow(dst, ea))
    })
}

/// Converts every item on its own. Returns true if there are infinities or staleness marks among them.
fn convert(va: &mut [i64], ea: &mut [i16], src: &[f64]) -> bool {
    #[cfg(target_arch = "x86_64")]
    if crate::simd::has_avx2() {
        // SAFETY: the required CPU features have been detected.
        return unsafe { avx2::convert(va, ea, src) };
    }
    convert_scalar(va, ea, src)
}

fn convert_scalar(va: &mut [i64], ea: &mut [i16], src: &[f64]) -> bool {
    let mut has_special_values = false;
    for ((v, e), &f) in va.iter_mut().zip(ea).zip(src) {
        (*v, *e) = from_float(f);
        has_special_values |= is_special_value(*v);
    }
    has_special_values
}

/// Scales `va` to the minimum exponent without loss of precision and returns this exponent.
///
/// `va` mustn't contain special values. Returns `None` and leaves `va` as is if some item may overflow.
fn align_exponents(va: &mut [i64], ea: &[i16]) -> Option<i16> {
    let (min_exp, max_exp) = ea.iter().fold((i16::MAX, i16::MIN), |(min, max), &e| (min.min(e), max.max(e)));
    if min_exp == max_exp {
        return Some(min_exp);
    }
    let max_abs = va.iter().fold(0, |max, v| v.unsigned_abs().max(max));
    let up_exp = i32::from(max_exp) - i32::from(min_exp);
    let max_abs = i64::try_from(max_abs).ok().filter(|&v| v <= V_MAX)?;
    if up_exp > i32::from(max_up_exponent(max_abs)) || up_exp as usize >= DECIMAL_MULTIPLIERS.len() {
        return None;
    }
    for (v, &e) in va.iter_mut().zip(ea) {
        *v *= DECIMAL_MULTIPLIERS[(e - min_exp) as usize];
    }
    Some(min_exp)
}

/// Scales `va` to the common exponent and returns it. Drops the lowest digits of small items if big ones overflow.
fn align_exponents_slow(va: &mut [i64], ea: &[i16]) -> i16 {
    let items = || va.iter().zip(ea).filter(|(v, _)| !is_special_value(**v));
    let Some(min_exp) = items().map(|(_, &e)| e).min() else {
        // All the values are special, no need in scaling them.
        return 0;
    };
    // Determine whether all the items may be upscaled to min_exp. If not, adjust min_exp accordingly.
    let down_exp = items().map(|(&v, &e)| e - min_exp - max_up_exponent(v)).max().unwrap_or(0).max(0);
    let min_exp = min_exp + down_exp;
    for (v, &e) in va.iter_mut().zip(ea) {
        if is_special_value(*v) {
            continue;
        }
        let mut adj_exp = e - min_exp;
        while adj_exp > 0 && *v != 0 {
            *v = v.wrapping_mul(10);
            adj_exp -= 1;
        }
        while adj_exp < 0 && *v != 0 {
            *v /= 10;
            adj_exp += 1;
        }
    }
    min_exp
}

#[cfg(target_arch = "x86_64")]
mod avx2 {
    use std::arch::x86_64::*;

    use crate::decimal::CONVERSION_PRECISION;

    /// Integers below this limit are converted between floats and `i64` by adding [`INT_MAGIC`].
    const INT_LIMIT: f64 = (1u64 << 51) as f64;
    const INT_MAGIC: f64 = (1u64 << 52) as f64;

    #[target_feature(enable = "avx2")]
    #[inline]
    fn abs(f: __m256d) -> __m256d {
        _mm256_andnot_pd(_mm256_set1_pd(-0.0), f)
    }

    #[target_feature(enable = "avx2")]
    #[inline]
    fn trunc(f: __m256d) -> __m256d {
        _mm256_round_pd::<{ _MM_FROUND_TO_ZERO | _MM_FROUND_NO_EXC }>(f)
    }

    /// Returns the mask of lanes with integers below [`INT_LIMIT`].
    #[target_feature(enable = "avx2")]
    #[inline]
    fn is_integer(abs: __m256d) -> __m256d {
        let small = _mm256_cmp_pd::<_CMP_LT_OQ>(abs, _mm256_set1_pd(INT_LIMIT));
        _mm256_and_pd(small, _mm256_cmp_pd::<_CMP_EQ_OQ>(trunc(abs), abs))
    }

    /// Converts non-negative integers `u` below [`INT_LIMIT`] to `i64` with the sign of `f`.
    #[target_feature(enable = "avx2")]
    #[inline]
    fn to_i64(u: __m256d, f: __m256d) -> __m256i {
        let magic = _mm256_set1_pd(INT_MAGIC);
        let u = _mm256_castpd_si256(_mm256_xor_pd(_mm256_add_pd(u, magic), magic));
        let sign = _mm256_cmpgt_epi64(_mm256_setzero_si256(), _mm256_castpd_si256(f));
        _mm256_sub_epi64(_mm256_xor_si256(u, sign), sign)
    }

    /// Returns `(u/10, mask)`, where the mask is set for lanes with `u%10 == 0`. `u` must be below [`INT_LIMIT`].
    #[target_feature(enable = "avx2")]
    #[inline]
    fn div10(u: __m256d) -> (__m256d, __m256d) {
        // The quotient is exact after truncation, since the error of the division is much smaller than 0.1.
        let ten = _mm256_set1_pd(10.0);
        let q = trunc(_mm256_div_pd(u, ten));
        (q, _mm256_cmp_pd::<_CMP_EQ_OQ>(_mm256_mul_pd(q, ten), u))
    }

    /// Converts `src` to integers if the common exponent is zero.
    ///
    /// Returns false if it isn't. `dst` contains garbage in this case.
    #[target_feature(enable = "avx2")]
    pub(super) fn convert_integers(dst: &mut [i64], src: &[f64]) -> bool {
        let (chunks, tail) = src.as_chunks::<4>();
        let (dst_chunks, dst_tail) = dst.as_chunks_mut::<4>();
        // The common exponent is zero if there is a zero or a number, which isn't a multiple of 10.
        let mut has_zero_exponent = false;
        for (out, items) in dst_chunks.iter_mut().zip(chunks) {
            // SAFETY: `items` holds 32 bytes; unaligned loads are allowed.
            let f = unsafe { _mm256_loadu_pd(items.as_ptr()) };
            let u = abs(f);
            if _mm256_movemask_pd(is_integer(u)) != 0xf {
                return false;
            }
            if !has_zero_exponent {
                let (_, is_multiple) = div10(u);
                let is_zero = _mm256_cmp_pd::<_CMP_EQ_OQ>(u, _mm256_setzero_pd());
                has_zero_exponent = _mm256_movemask_pd(_mm256_andnot_pd(is_zero, is_multiple)) != 0xf;
            }
            // SAFETY: `out` holds 32 bytes; unaligned stores are allowed.
            unsafe { _mm256_storeu_si256(out.as_mut_ptr().cast(), to_i64(u, f)) };
        }
        for (v, &f) in dst_tail.iter_mut().zip(tail) {
            if f.trunc() != f || f.abs() >= INT_LIMIT {
                return false;
            }
            *v = f as i64;
            has_zero_exponent |= *v == 0 || *v % 10 != 0;
        }
        has_zero_exponent
    }

    /// See [`super::convert_scalar`].
    #[target_feature(enable = "avx2")]
    pub(super) fn convert(va: &mut [i64], ea: &mut [i16], src: &[f64]) -> bool {
        let mut has_special_values = false;
        let (vs, vs_tail) = va.as_chunks_mut::<4>();
        let (es, es_tail) = ea.as_chunks_mut::<4>();
        let (fs, fs_tail) = src.as_chunks::<4>();
        for ((v, e), f) in vs.iter_mut().zip(es).zip(fs) {
            // SAFETY: `f` holds 4 items; unaligned loads are allowed.
            let items = unsafe { _mm256_loadu_pd(f.as_ptr()) };
            let Some((decimals, exponents)) = convert4(items) else {
                has_special_values |= super::convert_scalar(v, e, f);
                continue;
            };
            let mut wide = [0i64; 4];
            // SAFETY: `v` and `wide` hold 4 items; unaligned stores are allowed.
            unsafe {
                _mm256_storeu_si256(v.as_mut_ptr().cast(), decimals);
                _mm256_storeu_si256(wide.as_mut_ptr().cast(), exponents);
            }
            e.iter_mut().zip(wide).for_each(|(e, x)| *e = x as i16);
        }
        has_special_values | super::convert_scalar(vs_tail, es_tail, fs_tail)
    }

    /// Performs the same floating-point operations as `positive_float_to_decimal` for 4 lanes at once.
    ///
    /// Returns `None` if some lane needs the full version of the algorithm.
    #[target_feature(enable = "avx2")]
    #[inline]
    fn convert4(items: __m256d) -> Option<(__m256i, __m256i)> {
        let mut f = abs(items);
        let integer = is_integer(f);
        let normal = _mm256_and_pd(
            _mm256_cmp_pd::<_CMP_LE_OQ>(f, _mm256_set1_pd(1e6)),
            _mm256_cmp_pd::<_CMP_GE_OQ>(f, _mm256_set1_pd(1e-6)),
        );
        if _mm256_movemask_pd(_mm256_or_pd(integer, normal)) != 0xf {
            return None;
        }
        let prec = _mm256_set1_pd(CONVERSION_PRECISION);
        let one = _mm256_set1_pd(1.0);
        let mut exponents = _mm256_setzero_si256();
        // Multiply lanes by 100 until the fractional part becomes too small comparing to the integer part.
        // All the lanes are below `prec` at the beginning, except of integers.
        let mut active = _mm256_xor_pd(integer, _mm256_castsi256_pd(_mm256_set1_epi64x(-1)));
        while _mm256_movemask_pd(active) != 0 {
            let x = trunc(f);
            let frac = _mm256_sub_pd(f, x);
            let round_down = _mm256_cmp_pd::<_CMP_LT_OQ>(_mm256_mul_pd(frac, prec), x);
            let round_up = _mm256_cmp_pd::<_CMP_LT_OQ>(_mm256_mul_pd(_mm256_sub_pd(one, frac), prec), x);
            let rounded = _mm256_blendv_pd(_mm256_add_pd(x, one), x, round_down);
            let done = _mm256_or_pd(round_down, round_up);
            let next = _mm256_blendv_pd(_mm256_mul_pd(f, _mm256_set1_pd(100.0)), rounded, done);
            f = _mm256_blendv_pd(f, next, active);
            active = _mm256_andnot_pd(done, active);
            let step = _mm256_and_si256(_mm256_castpd_si256(active), _mm256_set1_epi64x(-2));
            exponents = _mm256_add_epi64(exponents, step);
            active = _mm256_and_pd(active, _mm256_cmp_pd::<_CMP_LT_OQ>(f, prec));
        }
        // Minimize the result by converting trailing zeros to the exponent:
        // at most one zero for fractional numbers like the scalar code does, and all of them for integers.
        let mut u = trunc(f);
        let mut candidates = _mm256_cmp_pd::<_CMP_NEQ_OQ>(u, _mm256_setzero_pd());
        loop {
            let (q, is_multiple) = div10(u);
            let shrink = _mm256_and_pd(candidates, is_multiple);
            if _mm256_movemask_pd(shrink) == 0 {
                break;
            }
            u = _mm256_blendv_pd(u, q, shrink);
            exponents = _mm256_sub_epi64(exponents, _mm256_castpd_si256(shrink));
            candidates = _mm256_and_pd(shrink, integer);
        }
        Some((to_i64(u, items), exponents))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decimal::STALE_NAN;
    use crate::go_rand::Rand;

    /// The algorithm from Go without fast paths.
    fn naive(src: &[f64]) -> (Vec<i64>, i16) {
        if src.is_empty() || fastnum::is_float64_zeros(src) {
            return (vec![0; src.len()], 0);
        }
        let (mut va, mut ea) = (vec![0; src.len()], vec![0; src.len()]);
        convert_scalar(&mut va, &mut ea, src);
        let e = align_exponents_slow(&mut va, &ea);
        (va, e)
    }

    fn random_float(r: &mut Rand, kind: i64) -> f64 {
        let f = r.norm_float64();
        match kind {
            0 => (f * 1000.0).trunc(),
            1 => (f * 10.0).trunc() * 100.0,
            2 => (f * 1e4).round() / 100.0,
            3 => (f * 1e8).round() / 1e6,
            4 => f,
            5 => f * 1e-5,
            6 => f * 1e9,
            7 => (f * 1e18).trunc(),
            8 => f * 10f64.powi(r.int63n(600) as i32 - 300),
            9 => [0.0, -0.0, STALE_NAN, f64::INFINITY, f64::NEG_INFINITY, 5e-324][r.int63n(6) as usize],
            10 => f64::from_bits(r.int63() as u64),
            _ => [1e6, 1e-6, 1e12, 999_999.999_999, 0.1, 100.0, (1u64 << 51) as f64, 1e15][r.int63n(8) as usize],
        }
    }

    #[test]
    fn fast_paths_agree_with_naive_code() {
        let mut r = Rand::new(1);
        for round in 0..40_000 {
            let n = r.int63n(24) as usize;
            let kind = round % 14;
            let src: Vec<f64> = (0..n)
                .map(|_| {
                    let kind = if kind >= 12 { r.int63n(12 - 7 * (kind - 12)) } else { kind };
                    random_float(&mut r, kind)
                })
                .collect();
            let (expected, e) = naive(&src);
            let mut got = vec![0; n];
            assert_eq!(floats_to_decimals(&mut got, &src), e, "src={src:?}");
            assert_eq!(got, expected, "src={src:?}");

            let (mut va, mut ea) = (vec![0; n], vec![0; n]);
            let (mut va2, mut ea2) = (vec![0; n], vec![0; n]);
            assert_eq!(convert(&mut va, &mut ea, &src), convert_scalar(&mut va2, &mut ea2, &src), "src={src:?}");
            assert_eq!((va, ea), (va2, ea2), "src={src:?}");
        }
    }

    #[test]
    fn special_values_are_the_only_ones_reported() {
        assert!(convert(&mut [0; 4], &mut [0; 4], &[1.0, 2.5, f64::INFINITY, 4.0]));
        assert!(!convert(&mut [0; 4], &mut [0; 4], &[1.0, 2.5, 1e300, 4.0]));
    }
}
