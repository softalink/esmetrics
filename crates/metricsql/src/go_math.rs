//! Go's `math.Pow`, whose last bits differ from the libm `pow`.

/// `math.Pow`
pub(crate) fn pow(x: f64, y: f64) -> f64 {
    let is_odd_int = |v: f64| v.abs() < 2f64.powi(53) && v.fract() == 0.0 && (v as i64) & 1 == 1;
    if y == 0.0 || x == 1.0 {
        return 1.0;
    }
    if y == 1.0 {
        return x;
    }
    if x.is_nan() || y.is_nan() {
        return f64::NAN;
    }
    if x == 0.0 {
        return match (y < 0.0, x.is_sign_negative() && is_odd_int(y)) {
            (true, true) => f64::NEG_INFINITY,
            (true, false) => f64::INFINITY,
            (false, true) => x,
            (false, false) => 0.0,
        };
    }
    if y.is_infinite() {
        return match (x == -1.0, (x.abs() < 1.0) == (y > 0.0)) {
            (true, _) => 1.0,
            (false, true) => 0.0,
            (false, false) => f64::INFINITY,
        };
    }
    if x.is_infinite() {
        if x < 0.0 {
            // Pow(-0, -y)
            return pow(1.0 / x, -y);
        }
        return if y < 0.0 { 0.0 } else { f64::INFINITY };
    }
    if y == 0.5 {
        return x.sqrt();
    }
    if y == -0.5 {
        return 1.0 / x.sqrt();
    }

    let abs_y = y.abs();
    let (mut yi, mut yf) = (abs_y.trunc(), abs_y.fract());
    if yf != 0.0 && x < 0.0 {
        return f64::NAN;
    }
    if yi >= 2f64.powi(63) {
        // yi is a large even int which overflows or underflows the result.
        return match (x == -1.0, (x.abs() < 1.0) == (y > 0.0)) {
            (true, _) => 1.0,
            (false, true) => 0.0,
            (false, false) => f64::INFINITY,
        };
    }

    // ans = a1 * 2**ae
    let mut a1 = 1.0;
    let mut ae: i64 = 0;
    if yf != 0.0 {
        if yf > 0.5 {
            yf -= 1.0;
            yi += 1.0;
        }
        a1 = (yf * x.ln()).exp();
    }

    // Repeated squaring in the normalized form x1 * 2**xe.
    let (mut x1, mut xe) = frexp(x);
    let mut i = yi as i64;
    while i != 0 {
        if !(-(1 << 12)..=1 << 12).contains(&xe) {
            // Catastrophic overflow or underflow.
            ae += xe;
            break;
        }
        if i & 1 == 1 {
            a1 *= x1;
            ae += xe;
        }
        x1 *= x1;
        xe <<= 1;
        if x1 < 0.5 {
            x1 += x1;
            xe -= 1;
        }
        i >>= 1;
    }

    if y < 0.0 {
        a1 = 1.0 / a1;
        ae = -ae;
    }
    ldexp(a1, ae)
}

const EXPONENT_MASK: u64 = 0x7ff << 52;
/// The smallest positive normal value.
const SMALLEST_NORMAL: f64 = f64::MIN_POSITIVE;

/// Returns `(frac, exp)` with `frac * 2**exp == f` and `0.5 <= |frac| < 1` for finite non-zero `f`.
fn frexp(f: f64) -> (f64, i64) {
    if f == 0.0 || !f.is_finite() {
        return (f, 0);
    }
    let (f, mut exp) = if f.abs() < SMALLEST_NORMAL { (f * 2f64.powi(52), -52) } else { (f, 0) };
    let bits = f.to_bits();
    exp += ((bits & EXPONENT_MASK) >> 52) as i64 - 1022;
    (f64::from_bits(bits & !EXPONENT_MASK | 1022 << 52), exp)
}

/// Returns `frac * 2**exp`.
fn ldexp(frac: f64, exp: i64) -> f64 {
    if frac == 0.0 || !frac.is_finite() {
        return frac;
    }
    let (frac, e) = frexp(frac);
    // Normalize to [1, 2).
    let (frac, exp) = (frac * 2.0, exp.saturating_add(e - 1));
    let with_exp = |f: f64, exp: i64| f64::from_bits(f.to_bits() & !EXPONENT_MASK | ((exp + 1023) as u64) << 52);
    if exp < -1075 {
        return 0f64.copysign(frac);
    }
    if exp > 1023 {
        return f64::INFINITY.copysign(frac);
    }
    if exp < -1022 {
        // Denormal: multiply to round correctly.
        return with_exp(frac, exp + 53) * (1.0 / 2f64.powi(53));
    }
    with_exp(frac, exp)
}
