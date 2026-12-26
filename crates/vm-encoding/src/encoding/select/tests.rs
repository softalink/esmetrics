use super::*;
use crate::encoding::{
    MIN_COMPRESSIBLE_BLOCK_SIZE, get_compress_level, is_const, is_delta_const, is_gauge, marshal_values,
    unmarshal_values,
};
use crate::encoding::{marshal_int64_nearest_delta, marshal_int64_nearest_delta2};

mod corpus;
use corpus::Rng;

/// Returns the varints for `a` and the size of the marshaled `a` in Go.
fn marshal_like_go(a: &[i64], precision_bits: u8) -> (Vec<u8>, usize) {
    let mut varints = vec![];
    if is_const(a) || is_delta_const(a) {
        // These blocks are marshaled in the same way.
        marshal_values(&mut varints, a, precision_bits);
        let size = varints.len();
        return (varints, size);
    }
    if is_gauge(a) {
        let precision_bits = if precision_bits < 6 { precision_bits + 2 } else { precision_bits };
        marshal_int64_nearest_delta(&mut varints, a, precision_bits);
    } else {
        marshal_int64_nearest_delta2(&mut varints, a, precision_bits);
    }
    let plain_size = varints.len();
    if plain_size < MIN_COMPRESSIBLE_BLOCK_SIZE {
        return (varints, plain_size);
    }
    let mut frame = vec![];
    zstd::compress_level(&mut frame, &varints, get_compress_level(a.len()));
    let size = if frame.len() as f64 > 0.9 * plain_size as f64 { plain_size } else { frame.len() };
    (varints, size)
}

/// The rule relies on the estimate, so the result may be bigger than the one from Go in theory.
/// There were no such blocks among 2.2 million random blocks from this corpus and a few other families.
#[test]
fn blocks_are_never_bigger_than_in_go() {
    let mut rng = Rng::new(1);
    for (name, generate) in corpus::FAMILIES {
        let (mut total, mut total_go) = (0, 0);
        for i in 0..600 {
            let n = corpus::random_len(&mut rng);
            let a = generate(&mut rng, n);
            let precision_bits = if i % 4 == 0 { 1 + rng.below(63) as u8 } else { 64 };
            let mut b = vec![];
            let (mt, first) = marshal_values(&mut b, &a, precision_bits);
            if precision_bits == 64 {
                let mut got = vec![];
                unmarshal_values(&mut got, &b, mt, first, n).unwrap();
                assert!(got == a, "{name}: wrong roundtrip for {a:?}");
            }
            let (_, size_go) = marshal_like_go(&a, precision_bits);
            assert!(b.len() <= size_go, "{name}: n={n} precision_bits={precision_bits}: {} > {size_go}", b.len());
            total += b.len();
            total_go += size_go;
        }
        assert!(total <= total_go, "{name}");
    }
}

/// Every small size is checked, since zstd switches between frame and literal formats there.
#[test]
fn small_blocks_are_never_bigger_than_in_go() {
    let mut rng = Rng::new(2);
    for n in 2..700 {
        for (name, generate) in corpus::FAMILIES {
            let a = generate(&mut rng, n);
            let mut b = vec![];
            marshal_values(&mut b, &a, 64);
            let (_, size_go) = marshal_like_go(&a, 64);
            assert!(b.len() <= size_go, "{name}: n={n}: {} > {size_go}", b.len());
        }
    }
}

#[test]
fn noise_is_stored_as_literals() {
    let mut rng = Rng::new(3);
    for _ in 0..20 {
        let (varints, size_go) = marshal_like_go(&corpus::walk(&mut rng, 8192, 1.0), 64);
        assert!(!has_useful_matches(&varints, &LiteralStats::new(&varints)));
        let mut frame = vec![];
        assert!(compress_varints(&mut frame, &varints, 8192));
        let mut literals = vec![];
        zstd::compress_literals(&mut literals, &varints);
        assert_eq!(frame, literals);
        assert!(frame.len() * 10 < size_go * 9, "{} vs {size_go}", frame.len());
    }
}

#[test]
fn repeated_data_uses_matches() {
    let pattern: Vec<u8> = (0..50u32).map(|i| (i * i % 127) as u8).collect();
    let varints = pattern.repeat(40);
    assert!(has_useful_matches(&varints, &LiteralStats::new(&varints)));
    let mut frame = vec![1, 2, 3];
    assert!(compress_varints(&mut frame, &varints, 2000));
    let mut expected = vec![1, 2, 3];
    zstd::compress_level(&mut expected, &varints, 4);
    assert_eq!(frame, expected);
    assert!(frame.len() < 100);
}

/// Words at different phases of a short period mustn't evict each other from the hash table all the time.
#[test]
fn short_periods_are_always_detected() {
    let mut rng = Rng::new(6);
    for i in 0..100_000 {
        let period = 1 + i % 24;
        let pattern: Vec<u8> = (0..period).map(|_| rng.below(256) as u8).collect();
        let varints: Vec<u8> = pattern.into_iter().cycle().take(MIN_PREDICTABLE_SIZE + rng.below(400)).collect();
        assert!(has_useful_matches(&varints, &LiteralStats::new(&varints)), "period={period} {varints:?}");
    }
}

#[test]
fn incompressible_data_is_left_to_the_caller() {
    let mut rng = Rng::new(4);
    let varints: Vec<u8> = (0..5000).map(|_| rng.below(256) as u8).collect();
    let mut dst = vec![1, 2, 3];
    assert!(!compress_varints(&mut dst, &varints, 5000));
    assert_eq!(dst, [1, 2, 3]);
}

#[test]
fn log2_is_close_to_exact() {
    for n in (1..100_000).step_by(7) {
        let error = f64::from(log2(n)) / f64::from(BIT) - f64::from(n).log2();
        assert!(error.abs() < 0.15, "n={n} error={error}");
    }
}

#[test]
fn histograms_count_all_the_bytes() {
    let b = [&[1; 10][..], &[2; 10], &[3; 10], &[4; 13]].concat();
    let [q0, q1, q2, q3] = histograms(&b);
    assert_eq!((q0[1], q1[2], q2[3], q3[4]), (10, 10, 10, 13));
    assert_eq!([q0, q1, q2, q3].iter().flatten().sum::<u32>(), 43);
}

#[test]
fn blocks_with_different_parts_are_not_uniform() {
    let mut rng = Rng::new(5);
    let low: Vec<u8> = (0..1000).map(|_| rng.below(4) as u8).collect();
    let high: Vec<u8> = (0..1000).map(|_| rng.below(64) as u8).collect();
    assert!(LiteralStats::new(&low).is_uniform);
    assert!(LiteralStats::new(&high).is_uniform);
    assert!(!LiteralStats::new(&[low, high].concat()).is_uniform);
}
