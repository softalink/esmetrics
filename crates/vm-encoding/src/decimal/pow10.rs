//! Go-compatible `math.Pow10` and `math.Frexp`.
//!
//! `f64::powi` rounds differently, which would change the stored decimals.

static POW10: [f64; 32] = [
    1e0, 1e1, 1e2, 1e3, 1e4, 1e5, 1e6, 1e7, 1e8, 1e9, 1e10, 1e11, 1e12, 1e13, 1e14, 1e15, 1e16, 1e17, 1e18, 1e19, 1e20,
    1e21, 1e22, 1e23, 1e24, 1e25, 1e26, 1e27, 1e28, 1e29, 1e30, 1e31,
];
/// `10^(32*i)`
static POW10_POS32: [f64; 10] = [1e0, 1e32, 1e64, 1e96, 1e128, 1e160, 1e192, 1e224, 1e256, 1e288];
/// `10^(-32*i)`
static POW10_NEG32: [f64; 11] = [1e0, 1e-32, 1e-64, 1e-96, 1e-128, 1e-160, 1e-192, 1e-224, 1e-256, 1e-288, 1e-320];

/// Returns `10^n`.
pub(super) fn pow10(n: i32) -> f64 {
    let abs = n.unsigned_abs() as usize;
    match n {
        0..=308 => POW10_POS32[abs / 32] * POW10[abs % 32],
        -323..=-1 => POW10_NEG32[abs / 32] / POW10[abs % 32],
        309.. => f64::INFINITY,
        _ => 0.0,
    }
}

/// Returns `exp` such that `f = frac * 2^exp`, where `0.5 <= |frac| < 1`. `f` must be finite and non-zero.
pub(super) fn frexp_exponent(f: f64) -> i32 {
    const MANTISSA_BITS: i32 = 52;
    let (f, shift) = if f.is_subnormal() { (f * (1u64 << MANTISSA_BITS) as f64, MANTISSA_BITS) } else { (f, 0) };
    ((f.to_bits() >> MANTISSA_BITS) & 0x7ff) as i32 - 1022 - shift
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pow10_matches_go() {
        assert_eq!((pow10(0), pow10(22), pow10(-5), pow10(308)), (1.0, 1e22, 1e-5, 1e308));
        assert_eq!((pow10(309), pow10(-324), pow10(-323)), (f64::INFINITY, 0.0, 1e-323));
        assert_eq!((pow10(i32::MAX), pow10(i32::MIN)), (f64::INFINITY, 0.0));
    }

    #[test]
    fn frexp_exponent_matches_definition() {
        for (f, exp) in [(1.0, 1), (0.5, 0), (0.75, 0), (8.0, 4), (f64::MAX, 1024), (5e-324, -1073)] {
            assert_eq!(frexp_exponent(f), exp, "f={f}");
        }
        assert_eq!(frexp_exponent(f64::MIN_POSITIVE), -1021);
    }
}
