//! `lib/decimal`: conversion between floats and decimals `v*10^e`.
mod from_float;
mod pow10;
mod to_float;

pub use from_float::{append_float_to_decimal, floats_to_decimals};
pub use to_float::{append_decimal_to_float, decimals_to_floats};

use pow10::{frexp_exponent, pow10};

const V_INF_POS: i64 = i64::MAX;
const V_INF_NEG: i64 = i64::MIN;
const V_STALE_NAN: i64 = i64::MAX - 1;
const V_MAX: i64 = i64::MAX - 2;
const V_MIN: i64 = i64::MIN + 1;

/// Bit representation of the Prometheus staleness mark (aka stale NaN).
///
/// This mark is put by Prometheus at the end of time series for improving staleness detection.
/// See <https://www.robustperception.io/staleness-and-promql>
const STALE_NAN_BITS: u64 = 0x7ff0_0000_0000_0002;

/// A special NaN value, which is used as Prometheus staleness mark.
pub const STALE_NAN: f64 = f64::from_bits(STALE_NAN_BITS);

const CONVERSION_PRECISION: f64 = 1e12;

/// `10^i`
static DECIMAL_MULTIPLIERS: [i64; 19] = {
    let mut a = [1; 19];
    let mut i = 1;
    while i < a.len() {
        a[i] = 10 * a[i - 1];
        i += 1;
    }
    a
};

/// Calibrates `a` and `b` with the corresponding exponents `ae` and `be` and returns the resulting exponent.
pub fn calibrate_scale(a: &mut [i64], ae: i16, b: &mut [i64], be: i16) -> i16 {
    if ae == be {
        return ae;
    }
    // In Go's order: two empty inputs give `be`.
    if a.is_empty() {
        return be;
    }
    if b.is_empty() {
        return ae;
    }
    let (a, ae, b, be) = if ae < be { (b, be, a, ae) } else { (a, ae, b, be) };

    // Zeros and special values do not depend on exponent, no need to scale them.
    // Return other side exponent in order to prevent bogus exponent.
    // See https://github.com/VictoriaMetrics/VictoriaMetrics/issues/12189
    if is_zeros_or_special_values(b) {
        return ae;
    }
    if is_zeros_or_special_values(a) {
        return be;
    }

    let exp_diff = ae.wrapping_sub(be);
    let down_exp = a.iter().map(|&v| exp_diff.wrapping_sub(max_up_exponent(v))).fold(0, i16::max);
    let up_exp = exp_diff - down_exp;
    if up_exp > 0 {
        let m = decimal_multiplier(up_exp);
        a.iter_mut().filter(|v| !is_special_value(**v)).for_each(|v| *v = v.wrapping_mul(m));
    }
    if down_exp > 18 {
        b.iter_mut().filter(|v| !is_special_value(**v)).for_each(|v| *v = 0);
    } else if down_exp > 0 {
        let m = decimal_multiplier(down_exp);
        b.iter_mut().filter(|v| !is_special_value(**v)).for_each(|v| *v /= m);
    }
    be.wrapping_add(down_exp)
}

fn is_zeros_or_special_values(va: &[i64]) -> bool {
    va.iter().all(|&v| v == 0 || is_special_value(v))
}

fn decimal_multiplier(exp: i16) -> i64 {
    usize::try_from(exp).ok().and_then(|exp| DECIMAL_MULTIPLIERS.get(exp)).copied().unwrap_or(1)
}

/// Returns the maximum exponent, which `v` may be scaled up by without overflow.
fn max_up_exponent(v: i64) -> i16 {
    if v == 0 || is_special_value(v) {
        // Any exponent allowed for zeroes and special values.
        return 1024;
    }
    let v = v.unsigned_abs();
    DECIMAL_MULTIPLIERS.iter().skip(1).take_while(|&&m| v <= (i64::MAX / m) as u64).count() as i16
}

/// Rounds `f` to the given number of decimal digits after the point.
///
/// See also [`round_to_significant_figures`].
pub fn round_to_decimal_digits(f: f64, digits: i32) -> f64 {
    if is_stale_nan(f) || digits <= -100 || digits >= 100 {
        return f;
    }
    let m = pow10(digits);
    (f * m).round() / m
}

/// Rounds `f` to value with the given number of significant figures.
///
/// See also [`round_to_decimal_digits`].
pub fn round_to_significant_figures(f: f64, digits: i32) -> f64 {
    if digits <= 0 || digits >= 18 || !f.is_finite() || f == 0.0 {
        return f;
    }
    let n = DECIMAL_MULTIPLIERS[digits as usize];
    let (v, mut e) = positive_float_to_decimal(f.abs());
    let mut v = v.min(V_MAX);
    let mut rem = 0;
    while v > n {
        rem = v % 10;
        v /= 10;
        e += 1;
    }
    if rem >= 5 {
        v += 1;
    }
    to_float(if f < 0.0 { -v } else { v }, e)
}

/// Returns `f=v*10^e`.
pub fn to_float(v: i64, e: i16) -> f64 {
    if is_special_value(v) {
        return special_to_float(v);
    }
    // Increase conversion precision for negative exponents by dividing by e10.
    if e < 0 { v as f64 / pow10(-i32::from(e)) } else { v as f64 * pow10(i32::from(e)) }
}

fn is_special_value(v: i64) -> bool {
    !(V_MIN..=V_MAX).contains(&v)
}

#[cold]
fn special_to_float(v: i64) -> f64 {
    match v {
        V_INF_POS => f64::INFINITY,
        V_INF_NEG => f64::NEG_INFINITY,
        _ => STALE_NAN,
    }
}

/// Returns true if `f` represents Prometheus staleness mark.
#[inline]
pub fn is_stale_nan(f: f64) -> bool {
    f.to_bits() == STALE_NAN_BITS
}

/// Returns true if `i` represents Prometheus staleness mark.
#[inline]
pub fn is_stale_nan_int64(i: i64) -> bool {
    i == V_STALE_NAN
}

/// Converts `f` to `v*10^e`. It tries minimizing `v`.
///
/// For instance, for `f = -1.234` it returns `v = -1234, e = -3`.
///
/// It doesn't work properly with NaN values other than Prometheus staleness mark, so don't pass them here.
pub fn from_float(f: f64) -> (i64, i16) {
    if f == 0.0 {
        return (0, 0);
    }
    if is_stale_nan(f) {
        return (V_STALE_NAN, 0);
    }
    if f.is_infinite() {
        // Limit infs by max and min values for int64
        return (if f > 0.0 { V_INF_POS } else { V_INF_NEG }, 0);
    }
    if f > 0.0 {
        let (v, e) = positive_float_to_decimal(f);
        return (v.min(V_MAX), e);
    }
    let (v, e) = positive_float_to_decimal(-f);
    (v.wrapping_neg().max(V_MIN), e)
}

/// Converts `f` to `u64` like Go does on amd64: values that do not fit are converted to `1<<63`.
fn float_to_uint64(f: f64) -> u64 {
    const LIMIT: f64 = 18_446_744_073_709_551_616.0;
    if f < LIMIT { f as u64 } else { 1 << 63 }
}

fn positive_float_to_decimal(f: f64) -> (i64, i16) {
    // There is no need in checking for f == 0, since it should be already checked by the caller.
    let u = float_to_uint64(f);
    if u as f64 != f {
        return positive_float_to_decimal_slow(f);
    }
    // Fast path for integers.
    if u < 1 << 55 && !u.is_multiple_of(10) {
        return (u as i64, 0);
    }
    get_decimal_and_scale(u)
}

fn get_decimal_and_scale(mut u: u64) -> (i64, i16) {
    let mut scale = 0;
    while u >= 1 << 55 {
        // Remove trailing garbage bits left after float64->uint64 conversion,
        // since float64 contains only 53 significant bits.
        // See https://en.wikipedia.org/wiki/Double-precision_floating-point_format
        u /= 10;
        scale += 1;
    }
    if !u.is_multiple_of(10) {
        return (u as i64, scale);
    }
    // Minimize v by converting trailing zeros to scale.
    u /= 10;
    scale += 1;
    while u != 0 && u.is_multiple_of(10) {
        u /= 10;
        scale += 1;
    }
    (u as i64, scale)
}

fn positive_float_to_decimal_slow(mut f: f64) -> (i64, i16) {
    // Slow path for floating point numbers.
    let mut scale = 0;
    let mut prec = CONVERSION_PRECISION;
    if !(1e-6..=1e6).contains(&f) && !f.is_nan() {
        // Normalize f, so it is in the small range suitable for the next loop.
        if f > 1e6 {
            // Increase conversion precision for big numbers.
            // See https://github.com/VictoriaMetrics/VictoriaMetrics/issues/213
            prec = 1e15;
        }
        // Bound the exponent according to https://en.wikipedia.org/wiki/Double-precision_floating-point_format
        // This fixes the issue https://github.com/VictoriaMetrics/VictoriaMetrics/issues/1114
        let exp = frexp_exponent(f).clamp(-1022, 1023);
        scale = (f64::from(exp) * std::f64::consts::LOG10_2) as i16;
        f *= pow10(-i32::from(scale));
    }

    // Multiply f by 100 until the fractional part becomes too small comparing to integer part.
    while f < prec {
        let x = f.trunc();
        let frac = f - x;
        if frac * prec < x {
            f = x;
            break;
        }
        if (1.0 - frac) * prec < x {
            f = x + 1.0;
            break;
        }
        f *= 100.0;
        scale -= 2;
    }
    let u = float_to_uint64(f);
    if !u.is_multiple_of(10) {
        return (u as i64, scale);
    }
    // Minimize u by converting trailing zero to scale.
    ((u / 10) as i64, scale + 1)
}

#[cfg(test)]
mod tests;
