use super::*;
use crate::go_rand::Rand;

/// Returns random items whose varints mostly take up to `max_bytes` bytes.
fn random_items(r: &mut Rand, n: usize, max_bytes: i64) -> Vec<i64> {
    (0..n)
        .map(|_| {
            let bits = if r.int63n(50) == 0 { 63 } else { 7 * (1 + r.int63n(max_bytes)) - 1 };
            let v = (r.int63() >> (63 - bits.min(63))) as u64;
            zigzag_decode(v.wrapping_mul(1 + r.int63n(2) as u64))
        })
        .collect()
}

fn naive_encode<const MODE: u8>(src: &[i64]) -> Vec<u8> {
    let mut dst = vec![];
    for i in 0..src.len().saturating_sub(context_len(MODE)) {
        let mut u = encoded_item::<MODE>(src, i);
        while u >= 0x80 {
            dst.push(u as u8 | 0x80);
            u >>= 7;
        }
        dst.push(u as u8);
    }
    dst
}

fn check_mode<const MODE: u8>(src: &[i64]) {
    let expected = naive_encode::<MODE>(src);
    let mut encoded = vec![42];
    encode::<MODE>(&mut encoded, src);
    assert_eq!(encoded[1..], expected, "mode={MODE} src={src:?}");
    let mut encoded = vec![42];
    encode_scalar::<MODE>(&mut encoded, src);
    assert_eq!(encoded[1..], expected, "mode={MODE} src={src:?}");

    let skip = context_len(MODE);
    if src.len() < skip {
        return;
    }
    let state = match MODE {
        mode::DELTA => State { v: src[0], d: 0 },
        mode::DELTA2 => State { v: src[1], d: src[1].wrapping_sub(src[0]) },
        _ => State::default(),
    };
    let items = &src[skip..];
    for tail in [&[][..], &[1; 40]] {
        let input = [&expected[..], tail].concat();
        let mut dst = vec![0; items.len()];
        assert_eq!(decode::<MODE>(&mut dst, &input, state).unwrap(), tail);
        assert_eq!(dst, items, "mode={MODE}");
        dst.fill(0);
        assert_eq!(decode_scalar::<MODE>(&mut dst, &input, 0, state).unwrap(), tail);
        assert_eq!(dst, items, "mode={MODE}");
    }
}

#[test]
fn simd_and_scalar_paths_agree_with_naive_code() {
    let mut r = Rand::new(1);
    for round in 0..6000 {
        let n = r.int63n(200) as usize;
        let mut items = random_items(&mut r, n, 1 + round % 9);
        if round % 2 == 0 {
            // Make deltas small instead of values.
            let (mut v, mut d) = (r.int63(), r.int63n(1000));
            for x in &mut items {
                d = if round % 4 == 0 { d.wrapping_add(*x) } else { *x };
                v = v.wrapping_add(d);
                *x = v;
            }
        }
        check_mode::<{ mode::UNSIGNED }>(&items);
        check_mode::<{ mode::SIGNED }>(&items);
        check_mode::<{ mode::DELTA }>(&items);
        check_mode::<{ mode::DELTA2 }>(&items);
    }
}

#[test]
fn extreme_items_roundtrip() {
    let extremes = [i64::MIN, i64::MAX, 0, -1, 1, i64::MIN + 1, 63, 64, -64, -65, 8191, 8192, -8192, -8193];
    let items: Vec<i64> = (0..300).map(|i| extremes[(i * i + i / 7) % extremes.len()]).collect();
    check_mode::<{ mode::UNSIGNED }>(&items);
    check_mode::<{ mode::SIGNED }>(&items);
    check_mode::<{ mode::DELTA }>(&items);
    check_mode::<{ mode::DELTA2 }>(&items);
    // The biggest sums that fit narrow lanes in vectorized code.
    for d in [-64, 63, -8192, 8191, -(1 << 20), (1 << 20) - 1] {
        let linear: Vec<i64> = (0..100).map(|i| i * d).collect();
        let quadratic: Vec<i64> = (0..100).map(|i| i * i / 2 * d).collect();
        check_mode::<{ mode::SIGNED }>(&vec![d; 100]);
        check_mode::<{ mode::DELTA }>(&linear);
        check_mode::<{ mode::DELTA2 }>(&quadratic);
        check_mode::<{ mode::DELTA2 }>(&linear);
    }
}

#[test]
fn array_functions_match_single_item_functions() {
    let mut r = Rand::new(2);
    let vs = random_items(&mut r, 1000, 9);
    let us: Vec<u64> = vs.iter().map(|&v| v as u64).collect();
    let (mut signed, mut unsigned) = (vec![], vec![]);
    vs.iter().for_each(|&v| super::super::marshal_var_int64(&mut signed, v));
    us.iter().for_each(|&u| super::super::marshal_var_uint64(&mut unsigned, u));

    let mut b = vec![];
    marshal_var_int64s(&mut b, &vs);
    assert_eq!(b, signed);
    let mut got = vec![0; vs.len()];
    assert!(unmarshal_var_int64s(&mut got, &b).unwrap().is_empty());
    assert_eq!(got, vs);

    b.clear();
    marshal_var_uint64s(&mut b, &us);
    assert_eq!(b, unsigned);
    let mut got = vec![0; us.len()];
    assert!(unmarshal_var_uint64s(&mut got, &b).unwrap().is_empty());
    assert_eq!(got, us);
}

/// Error texts match Go. Invalid varints are placed after a long valid prefix in order to cover vectorized code.
#[test]
fn invalid_input_is_reported() {
    fn check(bad: &[u8], signed: &str, unsigned: &str) {
        for prefix_len in [0, 1, 40, 100] {
            // Bigger dst makes sure that decoding reaches the end of the input.
            let src = [&vec![2; prefix_len], bad].concat();
            let items = (prefix_len + 1).min(src.len());
            let err = unmarshal_var_int64s(&mut vec![0; items], &src).unwrap_err();
            assert_eq!(err.to_string(), signed, "prefix_len={prefix_len}");
            let err = unmarshal_var_uint64s(&mut vec![0; items], &src).unwrap_err();
            assert_eq!(err.to_string(), unsigned, "prefix_len={prefix_len}");
        }
    }
    check(
        &[0x81],
        "unexpected end of encoded varint at byte 1; src=81",
        "unexpected end of encoded varuint at byte 1; src=81",
    );
    check(
        &[0x81, 0x82],
        "unexpected end of encoded varint at byte 2; src=8182",
        "unexpected end of encoded varuint at byte 2; src=8182",
    );
    check(
        &[0x81, 0x82, 0x83],
        "unexpected end of encoded varint; src=818283",
        "unexpected end of encoded varint; src=818283",
    );
    let mut big = [0xff; 10];
    big[9] = 2;
    check(
        &big,
        "too big encoded varint; src=ffffffffffffffffff02",
        "too big encoded varuint; src=ffffffffffffffffff02",
    );
    let mut long = [0xff; 11];
    long[10] = 0;
    check(
        &long,
        "too long encoded varint; the maximum allowed length is 10 bytes; got 11 bytes; src=ffffffffffffffffffff00",
        "too long encoded varuint; the maximum allowed length is 10 bytes; got 11 bytes; src=ffffffffffffffffffff00",
    );
    // A long varint eats bytes of other items.
    let mut src = vec![2; 40];
    src[38] = 0x80;
    let err = unmarshal_var_int64s(&mut [0; 40], &src).unwrap_err();
    assert_eq!(err.to_string(), "cannot unmarshal varint from empty data");
    let err = unmarshal_var_int64s(&mut [0; 3], &[1, 2]).unwrap_err();
    assert_eq!(err.to_string(), "too small len(src)=2; it must be bigger or equal to len(dst)=3");
}
