mod errors;
mod pure;

use super::*;
use crate::go_rand::{Rand, unhex};

pub(super) fn hex(b: &[u8]) -> String {
    Hex(b).to_string()
}

/// `checkPrecisionBits`
pub(super) fn assert_precision(a: &[i64], b: &[i64], precision_bits: u8) {
    assert_eq!(a.len(), b.len());
    for (i, (&x, &y)) in a.iter().zip(b).enumerate() {
        let (hi, lo) = (x.max(y), x.min(y));
        let eps = hi.wrapping_sub(lo);
        if eps == 0 {
            continue;
        }
        let mut hi = hi.wrapping_abs();
        let mut pbe = 1;
        while eps < hi {
            hi >>= 1;
            pbe += 1;
        }
        assert!(pbe >= precision_bits, "too low precision {pbe} at {i}: {x} vs {y}; expecting {precision_bits}");
    }
}

#[test]
fn is_const() {
    let f = |a: &[i64], expected| assert_eq!(super::is_const(a), expected, "{a:?}");
    f(&[], false);
    f(&[1], true);
    f(&[1, 2], false);
    f(&[1, 1], true);
    f(&[1, 1, 1], true);
    f(&[1, 1, 2], false);
}

#[test]
fn is_delta_const() {
    let f = |a: &[i64], expected| assert_eq!(super::is_delta_const(a), expected, "{a:?}");
    f(&[], false);
    f(&[1], false);
    f(&[1, 2], true);
    f(&[1, 2, 3], true);
    f(&[3, 2, 1], true);
    f(&[3, 2, 1, 0, -1, -2], true);
    f(&[3, 2, 1, 0, -1, -2, 2], false);
    f(&[1, 1], true);
    f(&[1, 2, 1], false);
    f(&[1, 2, 4], false);
}

#[test]
fn is_gauge() {
    let f = |a: &[i64], expected| assert_eq!(super::is_gauge(a), expected, "{a:?}");
    f(&[], false);
    f(&[0], false);
    f(&[1, 2], false);
    f(&[0, 1, 2, 3, 4, 5], false);
    f(&[0, -1, -2, -3, -4], true);
    f(&[0, 0, 0, 0, 0, 0, 0], false);
    f(&[1, 1, 1, 1, 1], false);
    f(&[1, 1, 2, 2, 2, 2], false);
    f(&[1, 17, 2, 3], false);
    f(&[1, 5, 2, 3], true);
    f(&[1, 5, 2, 3, 2], true);
    f(&[-1, -5, -2, -3], true);
    f(&[-1, -5, -2, -3, -2], true);
    f(&[5, 6, 4, 3, 2], true);
    f(&[4, 5, 6, 5, 4, 3, 2], true);
    f(&[1064, 1132, 1083, 1062, 856, 747], true);
}

#[test]
fn ensure_non_decreasing_sequence() {
    let f = |a: &[i64], v_min, v_max, expected: &[i64]| {
        let mut a = a.to_vec();
        super::ensure_non_decreasing_sequence(&mut a, v_min, v_max);
        assert_eq!(a, expected);
    };
    f(&[], -1234, -34, &[]);
    f(&[123], -1234, -1234, &[-1234]);
    f(&[123], -1234, 345, &[345]);
    f(&[-23, -14], -23, -14, &[-23, -14]);
    f(&[-23, -14], -25, 0, &[-25, 0]);
    f(&[0, -1, 10, 5, 6, 7], 2, 8, &[2, 2, 8, 8, 8, 8]);
    f(&[0, -1, 10, 5, 6, 7], -2, 8, &[-2, -1, 8, 8, 8, 8]);
    f(&[0, -1, 10, 5, 6, 7], -2, 12, &[-2, -1, 10, 10, 10, 12]);
    f(&[1, 2, 1, 3, 4, 5], 1, 5, &[1, 2, 2, 3, 4, 5]);
}

fn check_int64_array(va: &[i64], precision_bits: u8, mt_expected: MarshalType) {
    let mut b = vec![];
    let (mt, first_value) = marshal_int64_array(&mut b, va, precision_bits);
    assert_eq!(mt, mt_expected, "va={va:?}, precision_bits={precision_bits}");
    let check_items = |got: &[i64]| match mt {
        MarshalType::CONST | MarshalType::DELTA_CONST => assert_eq!(got, va),
        _ => assert_precision(got, va, precision_bits),
    };
    let mut va_new = vec![];
    unmarshal_values(&mut va_new, &b, mt, first_value, va.len()).unwrap();
    check_items(&va_new);

    let mut b_new = vec![1, 2, 3];
    assert_eq!(marshal_int64_array(&mut b_new, va, precision_bits), (mt, first_value));
    assert_eq!(b_new[..3], [1, 2, 3]);
    assert_eq!(b_new[3..], b);

    let prefix = [4, 5, 6, 8];
    let mut va_new = prefix.to_vec();
    unmarshal_values(&mut va_new, &b, mt, first_value, va.len()).unwrap();
    assert_eq!(va_new[..4], prefix);
    check_items(&va_new[4..]);
}

/// Returns `n` running sums of `delta()` starting from `v`.
fn series(n: usize, mut v: i64, mut delta: impl FnMut() -> i64) -> Vec<i64> {
    (0..n)
        .map(|_| {
            v += delta();
            v
        })
        .collect()
}

#[test]
fn marshal_unmarshal_timestamps() {
    let mut r = Rand::new(1);
    let timestamps = series(8 * 1024, 0, || 30_000 * (r.norm_float64() * 5e2) as i64);
    let mut result = vec![];
    let (mt, first) = marshal_timestamps(&mut result, &timestamps, 3);
    let mut timestamps2 = vec![];
    unmarshal_timestamps(&mut timestamps2, &result, mt, first, timestamps.len()).unwrap();
    assert_precision(&timestamps, &timestamps2, 3);
}

#[test]
fn marshal_unmarshal_values() {
    let mut r = Rand::new(1);
    let values = series(8 * 1024, 0, || (r.norm_float64() * 1e2) as i64);
    let mut result = vec![];
    let (mt, first) = marshal_values(&mut result, &values, 3);
    let mut values2 = vec![];
    unmarshal_values(&mut values2, &result, mt, first, values.len()).unwrap();
    assert_precision(&values, &values2, 3);
}

#[test]
fn marshal_unmarshal_int64_array_generic() {
    let f = check_int64_array;
    f(&[1, 20, 234], 4, MarshalType::NEAREST_DELTA2);
    f(&[1, 20, -2345, 678934, 342], 4, MarshalType::NEAREST_DELTA);
    f(&[1, 20, 2345, 6789, 12342], 4, MarshalType::NEAREST_DELTA2);
    f(&[1], 4, MarshalType::CONST);
    f(&[1, 2], 4, MarshalType::DELTA_CONST);
    f(&[-1, 0, 1, 2, 3, 4, 5], 4, MarshalType::DELTA_CONST);
    f(&[-10, -1, 8, 17, 26], 4, MarshalType::DELTA_CONST);
    f(&[0, 0, 0, 0, 0, 0], 4, MarshalType::CONST);
    f(&[100, 100, 100, 100], 4, MarshalType::CONST);
}

/// The cgo variant of the Go test: both use the same zstd version.
#[test]
fn marshal_unmarshal_int64_array() {
    let mut r = Rand::new(1);
    let check = |va: &[i64], bits: std::ops::Range<u8>, mt| bits.for_each(|bits| check_int64_array(va, bits, mt));

    // nearest delta encoding
    let va = series(8 * 1024, 0, || (r.norm_float64() * 1e6) as i64);
    check(&va, 1..23, MarshalType::ZSTD_NEAREST_DELTA);
    check(&va, 23..65, MarshalType::NEAREST_DELTA);
    // nearest delta2 encoding
    let va = series(8 * 1024, 0, || 30_000_000 + (r.norm_float64() * 1e6) as i64);
    check(&va, 1..24, MarshalType::ZSTD_NEAREST_DELTA2);
    check(&va, 24..65, MarshalType::NEAREST_DELTA2);
    // short nearest delta encoding
    let va = series(6, 1000, || (r.norm_float64() * 100.0) as i64);
    check(&va, 1..65, MarshalType::NEAREST_DELTA);
    // short nearest delta2 encoding
    let va = series(6, 0, || 3000 + (r.norm_float64() * 100.0) as i64);
    check(&va, 5..65, MarshalType::NEAREST_DELTA2);
}

/// The values of Go's `TestMarshalInt64ArraySize`.
fn size_test_values() -> Vec<i64> {
    let mut r = Rand::new(1);
    let mut v = (r.float64() * 1e9) as i64;
    (0..8 * 1024)
        .map(|_| {
            let prev = v;
            v += 30_000 + (r.norm_float64() * 1e3) as i64;
            prev
        })
        .collect()
}

/// `testMarshalInt64ArraySize`
fn check_marshaled_size(va: &[i64], precision_bits: u8, min_size: usize, max_size: usize) {
    let mut b = vec![];
    marshal_int64_array(&mut b, va, precision_bits);
    assert!((min_size..=max_size).contains(&b.len()), "precision_bits={precision_bits}: got {} bytes", b.len());
}

/// The cgo variant of the Go test: both use the same zstd version.
#[test]
fn marshal_int64_array_size() {
    let va = size_test_values();
    let f = check_marshaled_size;
    f(&va, 1, 180, 1400);
    f(&va, 2, 250, 1550);
    f(&va, 3, 600, 1800);
    f(&va, 4, 1300, 2100);
    f(&va, 5, 2000, 3200);
    f(&va, 6, 3000, 4800);
    f(&va, 7, 4000, 6400);
    f(&va, 8, 6000, 8000);
    f(&va, 9, 7000, 8800);
    f(&va, 10, 8000, 10000);
}

#[test]
fn unmarshal_int64_array_zstd_limit_fail() {
    let f = |src: &str, mt| {
        let err = format!("{:#}", unmarshal_int64_array(&mut [0; 10], &unhex(src), mt, 0).unwrap_err());
        assert!(err.contains("limit") || err.contains("window size exceeded"), "{err}");
    };
    // large input
    f(include_str!("../../testdata/zstd_window_limit.hex").trim(), MarshalType::ZSTD_NEAREST_DELTA2);
    // input with stream window size bigger than actual payload
    f("28b52ffd8400005ed0b209000030ecaf4412", MarshalType::ZSTD_NEAREST_DELTA2);
    // input with frame content bigger than actual payload
    f("28b52ffd8400005ed0b209000030ecaf4412", MarshalType::ZSTD_NEAREST_DELTA);
}

#[test]
fn compress_decompress_zstd() {
    let mut r = Rand::new(1);
    let random: Vec<u8> = (0..64 * 1024).map(|_| r.int31n_pow2(256) as u8).collect();
    for b in [&b"a"[..], b"foobarbaz", &random] {
        let mut bc = vec![];
        compress_zstd_level(&mut bc, b, 5);
        let mut b_new = vec![];
        decompress_zstd(&mut b_new, &bc).unwrap();
        assert_eq!(b_new, b);

        let mut bc_new = vec![1, 2, 33];
        compress_zstd_level(&mut bc_new, b, 5);
        assert_eq!(bc_new[..3], [1, 2, 33]);
        assert_eq!(bc_new[3..], bc);

        let mut b_new = vec![1, 2, 33];
        decompress_zstd(&mut b_new, &bc).unwrap();
        assert_eq!(b_new[..3], [1, 2, 33]);
        assert_eq!(&b_new[3..], b);
    }
}

#[test]
fn is_zstd() {
    // empty, less than 4 bytes, plain text
    for data in [&b""[..], b"foo", b"foobar"] {
        assert!(!super::is_zstd(data), "{data:?}");
    }
    // snappy compressed
    let mut b = vec![];
    crate::snappy::encode(&mut b, b"foobar");
    assert!(!super::is_zstd(&b));
    // zstd minimum and maximum compression levels
    for level in [-22, 22] {
        let mut b = vec![];
        compress_zstd_level(&mut b, b"foobar", level);
        assert!(super::is_zstd(&b), "level={level}");
    }
}

#[test]
fn unmarshal_int64_array_rejects_invalid_input() {
    let err = |items: usize, src: &[u8], mt| {
        let mut dst = vec![7, 8];
        let err = unmarshal_values(&mut dst, src, mt, 5, items).unwrap_err();
        assert_eq!(dst, [7, 8], "dst must keep its contents on error");
        format!("{err:#}")
    };
    let prefix = |items, len| format!("cannot unmarshal {items} values from len(src)={len} bytes: ");
    assert_eq!(err(3, &[], MarshalType(0)), prefix(3, 0) + "unknown MarshalType=0");
    assert_eq!(err(3, &[1], MarshalType::CONST), prefix(3, 1) + "unexpected data left in const encoding: 1 bytes");
    assert_eq!(err(3, &[], MarshalType::DELTA_CONST), prefix(3, 0) + "cannot unmarshal delta value for delta const");
    assert_eq!(
        err(3, &[2, 4], MarshalType::DELTA_CONST),
        prefix(3, 2) + "unexpected trailing data after delta const (d=1): 1 bytes"
    );
    assert!(check_marshal_type(MarshalType(6)).is_ok() && check_marshal_type(MarshalType(7)).is_err());
    assert!(check_precision_bits(0).is_err() && check_precision_bits(65).is_err());
}
