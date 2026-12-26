//! Generated from `aggr_test.go`.
use super::topk::{greater_with_nans, less_with_nans};

use super::*;
use crate::gocompat::sort::sort_slice;

const NAN: f64 = f64::NAN;

#[test]
fn sort_with_na_ns() {
    let equal = |a: &[f64], b: &[f64]| a.iter().zip(b).all(|(x, y)| x.is_nan() && y.is_nan() || x == y);
    let f = |a: &[f64], asc: &[f64], desc: &[f64]| {
        let mut copy = a.to_vec();
        sort_slice(&mut copy, |&x, &y| less_with_nans(x, y));
        assert!(equal(&copy, asc), "asc: got {copy:?}; want {asc:?}");
        let mut copy = a.to_vec();
        sort_slice(&mut copy, |&x, &y| greater_with_nans(x, y));
        assert!(equal(&copy, desc), "desc: got {copy:?}; want {desc:?}");
    };
    f(&[], &[], &[]);
    f(&[1.0], &[1.0], &[1.0]);
    f(&[1.0, NAN, 3.0, 2.0], &[NAN, 1.0, 2.0, 3.0], &[NAN, 3.0, 2.0, 1.0]);
    f(&[NAN], &[NAN], &[NAN]);
    f(&[NAN, NAN, NAN], &[NAN, NAN, NAN], &[NAN, NAN, NAN]);
    f(&[NAN, 1.0, NAN], &[NAN, NAN, 1.0], &[NAN, NAN, 1.0]);
    f(&[NAN, 1.0, 0.0, 2.0, NAN], &[NAN, NAN, 0.0, 1.0, 2.0], &[NAN, NAN, 2.0, 1.0, 0.0]);
}

#[test]
fn mode_no_na_ns() {
    let f = |prev: f64, a: &[f64], expected: f64| {
        let result = mode_no_nans(prev, &mut a.to_vec());
        assert!(result.is_nan() && expected.is_nan() || result == expected, "got {result}; want {expected}");
    };
    f(NAN, &[], NAN);
    f(NAN, &[123.0], 123.0);
    f(NAN, &[1.0, 2.0, 3.0], 1.0);
    f(NAN, &[1.0, 2.0, 2.0], 2.0);
    f(NAN, &[1.0, 1.0, 2.0], 1.0);
    f(NAN, &[1.0, 1.0, 1.0], 1.0);
    f(NAN, &[1.0, 2.0, 2.0, 3.0], 2.0);
    f(NAN, &[1.0, 1.0, 2.0, 2.0, 3.0, 3.0, 3.0], 3.0);
    f(1.0, &[2.0, 3.0, 4.0, 5.0], 1.0);
    f(1.0, &[2.0, 2.0], 2.0);
    f(1.0, &[2.0, 3.0, 3.0], 3.0);
    f(1.0, &[2.0, 4.0, 3.0, 4.0, 3.0, 4.0], 4.0);
    f(1.0, &[2.0, 3.0, 3.0, 4.0, 4.0], 3.0);
    f(1.0, &[4.0, 3.0, 2.0, 3.0, 4.0], 3.0);
}
