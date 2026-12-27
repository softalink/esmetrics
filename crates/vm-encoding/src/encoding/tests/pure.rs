//! The variants of the Go tests for builds without cgo (`encoding_pure_test.go`), which use another zstd encoder.
use super::*;

#[test]
fn marshal_unmarshal_int64_array() {
    let mut r = Rand::new(1);
    let check = |va: &[i64], bits: std::ops::Range<u8>, mt| bits.for_each(|bits| check_int64_array(va, bits, mt));

    // nearest delta encoding
    let va = series(8 * 1024, 0, || (r.norm_float64() * 1e6) as i64);
    check(&va, 1..14, MarshalType::ZSTD_NEAREST_DELTA);
    check(&va, 23..65, MarshalType::NEAREST_DELTA);
    // nearest delta2 encoding
    let va = series(8 * 1024, 0, || 30_000_000 + (r.norm_float64() * 1e6) as i64);
    check(&va, 1..15, MarshalType::ZSTD_NEAREST_DELTA2);
    check(&va, 24..65, MarshalType::NEAREST_DELTA2);
    // short nearest delta encoding
    let va = series(6, 1000, || (r.norm_float64() * 100.0) as i64);
    check(&va, 1..65, MarshalType::NEAREST_DELTA);
    // short nearest delta2 encoding
    let va = series(6, 0, || 3000 + (r.norm_float64() * 100.0) as i64);
    check(&va, 5..65, MarshalType::NEAREST_DELTA2);
}

#[test]
fn marshal_int64_array_size() {
    let va = size_test_values();
    let f = check_marshaled_size;
    f(&va, 1, 500, 1700);
    f(&va, 2, 600, 1800);
    f(&va, 3, 900, 2100);
    f(&va, 4, 1300, 2200);
    f(&va, 5, 2000, 3300);
    f(&va, 6, 3000, 5000);
    f(&va, 7, 4000, 6500);
    f(&va, 8, 6000, 8000);
    f(&va, 9, 7000, 8800);
    f(&va, 10, 8000, 17000);
}
