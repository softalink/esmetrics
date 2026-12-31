//! `lib/fastnum`: fast paths for arrays that consist of zeros or ones only.
use crate::simd::multiversion;

/// Number of items compared between early-exit checks.
const CHUNK: usize = 32;

/// Appends `items` zeros to `dst`.
pub fn append_int64_zeros(dst: &mut Vec<i64>, items: usize) {
    dst.resize(dst.len() + items, 0);
}

/// Appends `items` ones to `dst`.
pub fn append_int64_ones(dst: &mut Vec<i64>, items: usize) {
    dst.resize(dst.len() + items, 1);
}

/// Appends `items` zeros to `dst`.
pub fn append_float64_zeros(dst: &mut Vec<f64>, items: usize) {
    dst.resize(dst.len() + items, 0.0);
}

/// Appends `items` ones to `dst`.
pub fn append_float64_ones(dst: &mut Vec<f64>, items: usize) {
    dst.resize(dst.len() + items, 1.0);
}

/// Checks whether `a` contains only zeros.
pub fn is_int64_zeros(a: &[i64]) -> bool {
    all_int64_equal(a, 0)
}

/// Checks whether `a` contains only ones.
pub fn is_int64_ones(a: &[i64]) -> bool {
    all_int64_equal(a, 1)
}

/// Checks whether `a` contains only (positive) zeros.
pub fn is_float64_zeros(a: &[f64]) -> bool {
    all_float64_equal(a, 0.0)
}

/// Checks whether `a` contains only ones.
pub fn is_float64_ones(a: &[f64]) -> bool {
    all_float64_equal(a, 1.0)
}

/// Checks whether every item of `a` equals `v`.
#[inline]
pub(crate) fn all_int64_equal(a: &[i64], v: i64) -> bool {
    // The first item decides for nearly all the arrays seen in practice.
    a.first().is_none_or(|&x| x == v) && all_int64_equal_chunked(a, v)
}

/// Checks whether every item of `a` has the same bits as `v`.
#[inline]
fn all_float64_equal(a: &[f64], v: f64) -> bool {
    a.first().is_none_or(|x| x.to_bits() == v.to_bits()) && all_float64_equal_chunked(a, v)
}

multiversion! {
    fn all_int64_equal_chunked(a: &[i64], v: i64) -> bool = all_int64_equal_portable;
}

multiversion! {
    fn all_float64_equal_chunked(a: &[f64], v: f64) -> bool = all_float64_equal_portable;
}

#[inline(always)]
fn all_int64_equal_portable(a: &[i64], v: i64) -> bool {
    let (chunks, tail) = a.as_chunks::<CHUNK>();
    chunks.iter().all(|c| c.iter().fold(0, |acc, &x| acc | (x ^ v)) == 0) && tail.iter().all(|&x| x == v)
}

#[inline(always)]
fn all_float64_equal_portable(a: &[f64], v: f64) -> bool {
    let bits = v.to_bits();
    let (chunks, tail) = a.as_chunks::<CHUNK>();
    chunks.iter().all(|c| c.iter().fold(0, |acc, x| acc | (x.to_bits() ^ bits)) == 0)
        && tail.iter().all(|x| x.to_bits() == bits)
}

#[cfg(test)]
mod tests;
