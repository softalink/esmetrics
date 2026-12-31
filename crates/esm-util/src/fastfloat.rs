//! Port of `github.com/valyala/fastjson/fastfloat`. The rounding of the fast paths differs
//! from `str::parse`, so parsers must use these functions.
use anyhow::{Result, anyhow, bail};

use crate::stringsutil::quote_bytes as q;

const POW10: [f64; 17] = [1e0, 1e1, 1e2, 1e3, 1e4, 1e5, 1e6, 1e7, 1e8, 1e9, 1e10, 1e11, 1e12, 1e13, 1e14, 1e15, 1e16];

#[rustfmt::skip]
const POW10_TAB: [f64; 32] = [
    1e00, 1e01, 1e02, 1e03, 1e04, 1e05, 1e06, 1e07, 1e08, 1e09,
    1e10, 1e11, 1e12, 1e13, 1e14, 1e15, 1e16, 1e17, 1e18, 1e19,
    1e20, 1e21, 1e22, 1e23, 1e24, 1e25, 1e26, 1e27, 1e28, 1e29,
    1e30, 1e31,
];
const POW10_POS32: [f64; 10] = [1e00, 1e32, 1e64, 1e96, 1e128, 1e160, 1e192, 1e224, 1e256, 1e288];

/// Go's `math.Pow10` for exponents below 310 in magnitude.
fn pow10(n: i32) -> f64 {
    const NEG32: [f64; 11] = [1e-00, 1e-32, 1e-64, 1e-96, 1e-128, 1e-160, 1e-192, 1e-224, 1e-256, 1e-288, 1e-320];
    match n {
        0..=308 => POW10_POS32[n as usize / 32] * POW10_TAB[n as usize % 32],
        -323..=-1 => NEG32[(-n) as usize / 32] / POW10_TAB[(-n) as usize % 32],
        n if n > 0 => f64::INFINITY,
        _ => 0.0,
    }
}

fn std_parse<T: std::str::FromStr>(s: &[u8]) -> Option<T> {
    std::str::from_utf8(s).ok()?.parse().ok()
}

/// `ParseUint64`.
pub fn parse_uint64(s: &[u8]) -> Result<u64> {
    if s.is_empty() {
        bail!("cannot parse uint64 from empty string");
    }
    let mut i = 0;
    let mut d = 0u64;
    while i < s.len() && s[i].is_ascii_digit() {
        d = d.wrapping_mul(10).wrapping_add(u64::from(s[i] - b'0'));
        i += 1;
        if i > 18 {
            // The integer part may be out of range for uint64.
            return std_parse(s).ok_or_else(|| anyhow!("strconv.ParseUint: parsing {}: invalid syntax", q(s)));
        }
    }
    if i == 0 {
        bail!("cannot parse uint64 from {}", q(s));
    }
    if i < s.len() {
        bail!("unparsed tail left after parsing uint64 from {}: {}", q(s), q(&s[i..]));
    }
    Ok(d)
}

/// `ParseUint64BestEffort`.
pub fn parse_uint64_best_effort(s: &[u8]) -> u64 {
    parse_uint64(s).unwrap_or(0)
}

/// `ParseInt64`.
pub fn parse_int64(s: &[u8]) -> Result<i64> {
    if s.is_empty() {
        bail!("cannot parse int64 from empty string");
    }
    let minus = s[0] == b'-';
    let start = usize::from(minus);
    let mut i = start;
    let mut d = 0i64;
    while i < s.len() && s[i].is_ascii_digit() {
        d = d.wrapping_mul(10).wrapping_add(i64::from(s[i] - b'0'));
        i += 1;
        if i > 18 {
            // The integer part may be out of range for int64.
            return std_parse(s).ok_or_else(|| anyhow!("strconv.ParseInt: parsing {}: invalid syntax", q(s)));
        }
    }
    if i <= start {
        bail!("cannot parse int64 from {}", q(s));
    }
    if i < s.len() {
        bail!("unparsed tail left after parsing int64 form {}: {}", q(s), q(&s[i..]));
    }
    Ok(if minus { -d } else { d })
}

/// `ParseInt64BestEffort`.
pub fn parse_int64_best_effort(s: &[u8]) -> i64 {
    parse_int64(s).unwrap_or(0)
}

/// `Parse`: parses a floating-point number.
pub fn parse(s: &[u8]) -> Result<f64> {
    if s.is_empty() {
        bail!("cannot parse float64 from empty string");
    }
    let minus = s[0] == b'-';
    let mut i = usize::from(minus);
    let sign = |f: f64| if minus { -f } else { f };
    if i >= s.len() {
        bail!("cannot parse float64 from {}", q(s));
    }
    // The integer part might be elided.
    if s[i] == b'.' && (i + 1 >= s.len() || !s[i + 1].is_ascii_digit()) {
        bail!("missing integer and fractional part in {}", q(s));
    }
    let slow = || std_parse::<f64>(s).ok_or_else(|| anyhow!("strconv.ParseFloat: parsing {}: invalid syntax", q(s)));

    let mut d = 0u64;
    let j = i;
    while i < s.len() && s[i].is_ascii_digit() {
        d = d.wrapping_mul(10).wrapping_add(u64::from(s[i] - b'0'));
        i += 1;
        if i > 18 {
            return slow();
        }
    }
    if i <= j && s[i] != b'.' {
        let ss = &s[i..];
        let ss = ss.strip_prefix(b"+").unwrap_or(ss);
        // "infinity" is needed for OpenMetrics support.
        if ss.eq_ignore_ascii_case(b"inf") || ss.eq_ignore_ascii_case(b"infinity") {
            return Ok(sign(f64::INFINITY));
        }
        if ss.eq_ignore_ascii_case(b"nan") {
            // The bit pattern of Go's `math.NaN()`.
            return Ok(f64::from_bits(0x7FF8_0000_0000_0001));
        }
        bail!("unparsed tail left after parsing float64 from {}: {}", q(s), q(ss));
    }
    let mut f = d as f64;
    if i >= s.len() {
        return Ok(sign(f));
    }
    if s[i] == b'.' {
        i += 1;
        if i >= s.len() {
            // The fractional part might be elided. Go returns the value without the sign here.
            return Ok(f);
        }
        let k = i;
        while i < s.len() && s[i].is_ascii_digit() {
            d = d.wrapping_mul(10).wrapping_add(u64::from(s[i] - b'0'));
            i += 1;
            if i - j >= POW10.len() {
                return slow();
            }
        }
        if i < k {
            bail!("cannot find mantissa in {}", q(s));
        }
        // Convert the entire mantissa to a float at once to avoid rounding errors.
        f = d as f64 / POW10[i - k];
        if i >= s.len() {
            return Ok(sign(f));
        }
    }
    if s[i] == b'e' || s[i] == b'E' {
        i += 1;
        if i >= s.len() {
            bail!("cannot parse exponent in {}", q(s));
        }
        let mut exp_minus = false;
        if s[i] == b'+' || s[i] == b'-' {
            exp_minus = s[i] == b'-';
            i += 1;
            if i >= s.len() {
                bail!("cannot parse exponent in {}", q(s));
            }
        }
        let mut exp = 0i32;
        let j = i;
        while i < s.len() && s[i].is_ascii_digit() {
            exp = exp * 10 + i32::from(s[i] - b'0');
            i += 1;
            if exp > 300 {
                return slow();
            }
        }
        if i <= j {
            bail!("cannot parse exponent in {}", q(s));
        }
        f *= pow10(if exp_minus { -exp } else { exp });
        if i >= s.len() {
            return Ok(sign(f));
        }
    }
    bail!("cannot parse float64 from {}", q(s))
}

/// `ParseBestEffort`: like [`parse`], returning 0 on errors.
pub fn parse_best_effort(s: &[u8]) -> f64 {
    parse(s).unwrap_or(0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_go_edge_cases() {
        for (s, want) in [("1", 1.0), ("-1.5", -1.5), ("-1.", 1.0), (".5", 0.5), ("1e3", 1000.0), ("x", 0.0)] {
            assert_eq!(parse_best_effort(s.as_bytes()), want, "{s}");
        }
        assert!(parse(b"-Inf").is_ok_and(|f| f == f64::NEG_INFINITY));
        assert_eq!(parse_int64(b"1451606400000000000").ok(), Some(1_451_606_400_000_000_000));
        assert!(parse_int64(b"9223372036854775808").is_err());
    }
}
