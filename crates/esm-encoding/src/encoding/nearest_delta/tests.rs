use super::*;
use crate::encoding::tests::{assert_precision, hex};
use crate::go_rand::Rand;

/// The pair of functions under test.
struct Codec {
    marshal: fn(&mut Vec<u8>, &[i64], u8) -> i64,
    unmarshal: fn(&mut [i64], &[u8], i64) -> Result<()>,
}

const DELTA: Codec = Codec { marshal: super::marshal_int64_nearest_delta, unmarshal: unmarshal_int64_nearest_delta };
const DELTA2: Codec = Codec { marshal: super::marshal_int64_nearest_delta2, unmarshal: unmarshal_int64_nearest_delta2 };

impl Codec {
    fn check_marshal(&self, va: &[i64], precision_bits: u8, first_value_expected: i64, b_expected: &str) {
        for prefix in ["", "foobar"] {
            let mut b = prefix.as_bytes().to_vec();
            let first_value = (self.marshal)(&mut b, va, precision_bits);
            assert_eq!(first_value, first_value_expected, "va={va:?}, precision_bits={precision_bits}");
            assert_eq!(&b[..prefix.len()], prefix.as_bytes());
            assert_eq!(hex(&b[prefix.len()..]), b_expected, "va={va:?}, precision_bits={precision_bits}");
        }
    }

    fn check_roundtrip(&self, va: &[i64], precision_bits: u8) {
        let mut b = vec![];
        let first_value = (self.marshal)(&mut b, va, precision_bits);
        let mut va_new = vec![0; va.len()];
        (self.unmarshal)(&mut va_new, &b, first_value).unwrap();
        assert_precision(&va_new, va, precision_bits);
    }
}

/// Returns 1024 running sums of `delta(i)` starting from `v`.
fn series(mut v: i64, mut delta: impl FnMut(i64) -> i64) -> Vec<i64> {
    (0..1024)
        .map(|i| {
            v += delta(i);
            v
        })
        .collect()
}

#[test]
fn marshal_int64_nearest_delta() {
    let f = |va: &[i64], bits, first, b: &str| DELTA.check_marshal(va, bits, first, b);
    f(&[0], 4, 0, "");
    f(&[0, 0], 4, 0, "00");
    f(&[1, -3], 4, 1, "07");
    f(&[255, 255], 4, 255, "00");
    f(&[0, 1, 2, 3, 4, 5], 4, 0, "0202020202");
    f(&[5, 4, 3, 2, 1, 0], 1, 5, "0003000301");
    f(&[5, 4, 3, 2, 1, 0], 2, 5, "0003010101");
    f(&[5, 4, 3, 2, 1, 0], 3, 5, "0101010101");
    f(&[5, 4, 3, 2, 1, 0], 4, 5, "0101010101");
    f(&[-500, -600, -700, -800, -890], 1, -500, "00000000");
    f(&[-500, -600, -700, -800, -890], 2, -500, "0000ff0300");
    f(&[-500, -600, -700, -800, -890], 3, -500, "00ff01ff01ff01");
    f(&[-500, -600, -700, -800, -890], 4, -500, "7fff017fff01");
    f(&[-500, -600, -700, -800, -890], 5, -500, "bf01bf01bf01bf01");
    f(&[-500, -600, -700, -800, -890], 6, -500, "bf01bf01bf01bf01");
    f(&[-500, -600, -700, -800, -890], 7, -500, "bf01cf01bf01af01");
    f(&[-500, -600, -700, -800, -890], 8, -500, "c701c701c701af01");
}

#[test]
fn marshal_int64_nearest_delta2() {
    let f = |va: &[i64], bits, first, b: &str| DELTA2.check_marshal(va, bits, first, b);
    f(&[0, 0], 4, 0, "00");
    f(&[1, -3], 4, 1, "07");
    f(&[255, 255], 4, 255, "00");
    f(&[0, 1, 2, 3, 4, 5], 4, 0, "0200000000");
    f(&[5, 4, 3, 2, 1, 0], 4, 5, "0100000000");
    f(&[-5000, -6000, -7000, -8000, -8900], 1, -5000, "cf0f000000");
    f(&[-5000, -6000, -7000, -8000, -8900], 2, -5000, "cf0f000000");
    f(&[-5000, -6000, -7000, -8000, -8900], 3, -5000, "cf0f000000");
    f(&[-5000, -6000, -7000, -8000, -8900], 4, -5000, "cf0f00008001");
    f(&[-5000, -6000, -7000, -8000, -8900], 5, -5000, "cf0f0000c001");
    f(&[-5000, -6000, -7000, -8000, -8900], 6, -5000, "cf0f0000c001");
    f(&[-5000, -6000, -7000, -8000, -8900], 7, -5000, "cf0f0000c001");
    f(&[-5000, -6000, -7000, -8000, -8900], 8, -5000, "cf0f0000c801");
}

#[test]
fn marshal_unmarshal_int64_nearest_delta() {
    let codec = DELTA;
    let mut r = Rand::new(1);
    codec.check_roundtrip(&[0], 4);
    codec.check_roundtrip(&[0, 0], 4);
    codec.check_roundtrip(&[1, -3], 4);
    codec.check_roundtrip(&[255, 255], 4);
    codec.check_roundtrip(&[0, 1, 2, 3, 4, 5], 4);
    codec.check_roundtrip(&[5, 4, 3, 2, 1, 0], 4);
    codec.check_roundtrip(&[-5000000000000, -6000000000000, -7000000000000, -8000000000000, -8900000000000], 1);
    codec.check_roundtrip(&[-5000000000000, -6000000000000, -7000000000000, -8000000000000, -8900000000000], 2);
    codec.check_roundtrip(&[-5000000000000, -6000000000000, -7000000000000, -8000000000000, -8900000000000], 3);
    codec.check_roundtrip(&[-5000000000000, -5600000000000, -7000000000000, -8000000000000, -8900000000000], 4);

    // constant
    let va = series(9876543210123, |_| 0);
    codec.check_roundtrip(&va, 4);
    codec.check_roundtrip(&va, 63);
    // monotonically incremented
    let va = series(-35, |_| 8);
    codec.check_roundtrip(&va, 4);
    codec.check_roundtrip(&va, 63);
    // monotonically decremented
    let va = series(793, |_| -16);
    codec.check_roundtrip(&va, 4);
    codec.check_roundtrip(&va, 63);
    // quadratically incremented
    codec.check_roundtrip(&series(-1234567, |i| 32 + i), 4);
    // decremented with norm-float noise
    codec.check_roundtrip(&series(787933, |_| -(25 + (r.norm_float64() * 2.0) as i64)), 4);
    // incremented with random noise
    codec.check_roundtrip(&series(943854, |_| 30 + r.int63n(5)), 4);
    // constant with norm-float noise
    codec.check_roundtrip(&series(-12345, |_| (r.norm_float64() * 10.0) as i64), 4);
    // constant with random noise
    codec.check_roundtrip(&series(-12345, |_| r.int63n(15) - 1), 4);
}

#[test]
fn marshal_unmarshal_int64_nearest_delta2() {
    let codec = DELTA2;
    let mut r = Rand::new(1);
    codec.check_roundtrip(&[0, 0], 4);
    codec.check_roundtrip(&[1, -3], 4);
    codec.check_roundtrip(&[255, 255], 4);
    codec.check_roundtrip(&[0, 1, 2, 3, 4, 5], 4);
    codec.check_roundtrip(&[5, 4, 3, 2, 1, 0], 4);
    codec.check_roundtrip(&[-5000000000000, -6000000000000, -7000000000000, -8000000000000, -8900000000000], 1);
    codec.check_roundtrip(&[-5000000000000, -6000000000000, -7000000000000, -8000000000000, -8900000000000], 2);
    codec.check_roundtrip(&[-5000000000000, -6000000000000, -7000000000000, -8000000000000, -8900000000000], 3);
    codec.check_roundtrip(&[-5000000000000, -6000000000000, -7000000000000, -8000000000000, -8900000000000], 4);

    // constant
    let va = series(9876543210123, |_| 0);
    codec.check_roundtrip(&va, 4);
    codec.check_roundtrip(&va, 63);
    // monotonically incremented
    let va = series(-35, |_| 8);
    codec.check_roundtrip(&va, 4);
    codec.check_roundtrip(&va, 63);
    // monotonically decremented
    let va = series(793, |_| -16);
    codec.check_roundtrip(&va, 4);
    codec.check_roundtrip(&va, 63);
    // quadratically incremented
    let va = series(-1234567, |i| 32 + i);
    codec.check_roundtrip(&va, 4);
    codec.check_roundtrip(&va, 63);
    // decremented with norm-float noise
    codec.check_roundtrip(&series(787933, |_| -(25 + (r.norm_float64() * 2.0) as i64)), 4);
    // incremented with random noise
    codec.check_roundtrip(&series(943854, |_| 30 + r.int63n(5)), 4);
    // constant with norm-float noise
    codec.check_roundtrip(&series(-12345, |_| (r.norm_float64() * 10.0) as i64), 2);
    // constant with random noise
    codec.check_roundtrip(&series(-12345, |_| r.int63n(15) - 1), 3);
}

#[test]
fn nearest_delta() {
    fn f(next: i64, prev: i64, precision_bits: u8, d_expected: i64, trailing_zeros_expected: u8) {
        let tz = get_trailing_zeros(prev, precision_bits);
        assert_eq!(
            super::nearest_delta(next, prev, precision_bits, tz),
            (d_expected, trailing_zeros_expected),
            "next={next}, prev={prev}, precision_bits={precision_bits}"
        );
    }
    f(0, 0, 1, 0, 0);
    f(0, 0, 2, 0, 0);
    f(0, 0, 3, 0, 0);
    f(0, 0, 4, 0, 0);
    f(100, 100, 4, 0, 2);
    f(123456, 123456, 4, 0, 12);
    f(-123456, -123456, 4, 0, 12);
    f(9876543210, 9876543210, 4, 0, 29);
    f(1, 2, 3, -1, 0);
    f(2, 1, 3, 1, 0);
    f(-1, -2, 3, 1, 0);
    f(-2, -1, 3, -1, 0);
    f(0, 1, 1, -1, 0);
    f(1, 2, 1, -1, 0);
    f(2, 3, 1, 0, 1);
    f(1, 0, 1, 1, 0);
    f(2, 1, 1, 0, 1);
    f(2, 1, 2, 1, 0);
    f(2, 1, 3, 1, 0);
    f(0, -1, 1, 1, 0);
    f(-1, -2, 1, 1, 0);
    f(-2, -3, 1, 0, 1);
    f(-1, 0, 1, -1, 0);
    f(-2, -1, 1, 0, 1);
    f(-2, -1, 2, -1, 0);
    f(-2, -1, 3, -1, 0);
    f(0, 2, 3, -2, 0);
    f(3, 0, 3, 3, 0);
    f(4, 0, 3, 4, 0);
    f(5, 0, 3, 5, 0);
    f(6, 0, 3, 6, 0);
    f(0, 7, 3, -7, 0);
    f(8, 0, 3, 8, 1);
    f(9, 0, 3, 8, 1);
    f(15, 0, 3, 14, 1);
    f(16, 0, 3, 16, 2);
    f(17, 0, 3, 16, 2);
    f(18, 0, 3, 16, 2);
    f(0, 59, 6, -59, 0);
    f(128, 121, 1, 0, 7);
    f(128, 121, 2, 0, 6);
    f(128, 121, 3, 0, 5);
    f(128, 121, 4, 0, 4);
    f(128, 121, 5, 0, 3);
    f(128, 121, 6, 4, 2);
    f(128, 121, 7, 6, 1);
    f(128, 121, 8, 7, 0);
    f(32, 37, 1, 0, 5);
    f(32, 37, 2, 0, 4);
    f(32, 37, 3, 0, 3);
    f(32, 37, 4, -4, 2);
    f(32, 37, 5, -4, 1);
    f(32, 37, 6, -5, 0);
    f(-10, 20, 1, -24, 3);
    f(-10, 20, 2, -28, 2);
    f(-10, 20, 3, -30, 1);
    f(-10, 20, 4, -30, 0);
    f(-10, 21, 4, -31, 0);
    f(-10, 21, 5, -31, 0);
    f(10, -20, 1, 24, 3);
    f(10, -20, 2, 28, 2);
    f(10, -20, 3, 30, 1);
    f(10, -20, 4, 30, 0);
    f(10, -21, 4, 31, 0);
    f(10, -21, 5, 31, 0);
    f(1234000000000000, 1235000000000000, 1, 0, 50);
    f(1234000000000000, 1235000000000000, 10, 0, 41);
    f(1234000000000000, 1235000000000000, 35, -999999995904, 16);
    f(i64::MAX, 0, 1, i64::MAX, 2);
}

#[test]
fn unmarshal_reports_invalid_input() {
    let err =
        |codec: &Codec, items, src: &[u8]| format!("{:#}", (codec.unmarshal)(&mut vec![0; items], src, 0).unwrap_err());
    assert_eq!(err(&DELTA, 0, &[]), "itemsCount must be greater than 0; got 0");
    assert_eq!(err(&DELTA2, 1, &[]), "itemsCount must be greater than 1; got 1");
    assert_eq!(
        err(&DELTA, 2, &[2, 0xab]),
        "unexpected tail left after unmarshaling 2 items from 2 bytes; tail size=1; src=02AB; tail=AB"
    );
    assert_eq!(
        err(&DELTA2, 3, &[2, 0xab]),
        "cannot unmarshal nearest delta from 2 bytes; src=02AB: unexpected end of encoded varint at byte 1; src=ab"
    );
}
