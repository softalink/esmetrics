use super::*;
use std::fmt::Debug;

const SIZES: [usize; 8] = [0, 1, 10, 100, 1000, 10_000, 100_000, 8 * 1024 + 1];

fn check_is<T: Copy>(value: T, other: T, is: fn(&[T]) -> bool) {
    for n in SIZES {
        let mut a = vec![value; n];
        assert!(is(&a), "must return true for {n} items");
        if let Some(last) = a.last_mut() {
            *last = other;
            assert!(!is(&a), "must return false for {n} items");
        }
    }
}

fn check_append<T: Copy + PartialEq + Debug>(prefix: [T; 3], append: fn(&mut Vec<T>, usize), is: fn(&[T]) -> bool) {
    for n in SIZES {
        let mut a = vec![];
        append(&mut a, n);
        assert_eq!(a.len(), n);
        assert!(is(&a), "must return true for {n} items");

        let mut a = prefix.to_vec();
        append(&mut a, n);
        assert_eq!(a.len(), prefix.len() + n);
        assert_eq!(a[..prefix.len()], prefix);
        assert!(is(&a[prefix.len()..]), "must return true for {n} prefixed items");
    }
}

#[test]
fn is_int64_zeros() {
    check_is(0, 1, super::is_int64_zeros);
}

#[test]
fn is_int64_ones() {
    check_is(1, 0, super::is_int64_ones);
}

#[test]
fn is_float64_zeros() {
    check_is(0.0, 1.0, super::is_float64_zeros);
}

#[test]
fn is_float64_ones() {
    check_is(1.0, 0.0, super::is_float64_ones);
}

#[test]
fn append_int64_zeros() {
    check_append([1, 2, 3], super::append_int64_zeros, super::is_int64_zeros);
}

#[test]
fn append_int64_ones() {
    check_append([1, 2, 3], super::append_int64_ones, super::is_int64_ones);
}

#[test]
fn append_float64_zeros() {
    check_append([1.0, 2.0, 3.0], super::append_float64_zeros, super::is_float64_zeros);
}

#[test]
fn append_float64_ones() {
    check_append([1.0, 2.0, 3.0], super::append_float64_ones, super::is_float64_ones);
}

#[test]
fn single_mismatch_is_found_at_any_position() {
    for n in [1, 31, 32, 33, 100] {
        for i in 0..n {
            let mut ints = vec![7; n];
            ints[i] = 6;
            assert!(!all_int64_equal(&ints, 7) && !all_int64_equal_portable(&ints, 7), "n={n} i={i}");
            let mut floats = vec![0.0; n];
            floats[i] = -0.0;
            assert!(!super::is_float64_zeros(&floats) && !all_float64_equal_portable(&floats, 0.0), "n={n} i={i}");
        }
    }
}
