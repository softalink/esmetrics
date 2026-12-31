//! `nearest delta` and `nearest delta2` encodings.
use std::cell::RefCell;

use anyhow::{Context, Result, bail};

use super::int::marshal_var_int64;
use super::varint::{self, Hex, State, mode};

thread_local! {
    /// Deltas with reduced precision.
    static DELTAS: RefCell<Vec<i64>> = const { RefCell::new(Vec::new()) };
}

fn assert_precision_bits(precision_bits: u8) {
    if let Err(err) = super::check_precision_bits(precision_bits) {
        esm_runtime::panicf!("BUG: {err}");
    }
}

/// Appends `src` encoded with `nearest delta` to `dst` and returns the first value.
///
/// `precision_bits` must be in the range `1..=64`, where 1 means 50% precision,
/// while 64 means 100% precision, i.e. lossless encoding.
pub(super) fn marshal_int64_nearest_delta(dst: &mut Vec<u8>, src: &[i64], precision_bits: u8) -> i64 {
    let [first, tail @ ..] = src else {
        esm_runtime::panicf!("BUG: src must contain at least 1 item; got 0 items");
    };
    assert_precision_bits(precision_bits);
    if precision_bits == 64 {
        varint::encode::<{ mode::DELTA }>(dst, src);
        return *first;
    }
    DELTAS.with_borrow_mut(|deltas| {
        let mut v = *first;
        let mut trailing_zeros = get_trailing_zeros(v, precision_bits);
        deltas.clear();
        deltas.extend(tail.iter().map(|&next| {
            let d;
            (d, trailing_zeros) = nearest_delta(next, v, precision_bits, trailing_zeros);
            v = v.wrapping_add(d);
            d
        }));
        varint::encode::<{ mode::SIGNED }>(dst, deltas);
    });
    *first
}

/// Fills `dst` with items decoded from `src`, which must be produced by [`marshal_int64_nearest_delta`].
pub(super) fn unmarshal_int64_nearest_delta(dst: &mut [i64], src: &[u8], first_value: i64) -> Result<()> {
    let items_count = dst.len();
    let [first, tail @ ..] = dst else {
        bail!("itemsCount must be greater than 0; got 0");
    };
    *first = first_value;
    let rest = varint::decode::<{ mode::DELTA }>(tail, src, State { v: first_value, d: 0 });
    check_rest(rest, src, items_count)
}

/// Appends `src` encoded with `nearest delta2` to `dst` and returns the first value.
///
/// See [`marshal_int64_nearest_delta`] for the meaning of `precision_bits`.
pub(super) fn marshal_int64_nearest_delta2(dst: &mut Vec<u8>, src: &[i64], precision_bits: u8) -> i64 {
    let [first, second, tail @ ..] = src else {
        esm_runtime::panicf!("BUG: src must contain at least 2 items; got {} items", src.len());
    };
    assert_precision_bits(precision_bits);
    let mut d1 = second.wrapping_sub(*first);
    marshal_var_int64(dst, d1);
    if precision_bits == 64 {
        varint::encode::<{ mode::DELTA2 }>(dst, src);
        return *first;
    }
    DELTAS.with_borrow_mut(|deltas| {
        let mut v = *second;
        let mut trailing_zeros = get_trailing_zeros(v, precision_bits);
        deltas.clear();
        deltas.extend(tail.iter().map(|&next| {
            let d2;
            (d2, trailing_zeros) = nearest_delta(next.wrapping_sub(v), d1, precision_bits, trailing_zeros);
            d1 = d1.wrapping_add(d2);
            v = v.wrapping_add(d1);
            d2
        }));
        varint::encode::<{ mode::SIGNED }>(dst, deltas);
    });
    *first
}

/// Fills `dst` with items decoded from `src`, which must be produced by [`marshal_int64_nearest_delta2`].
pub(super) fn unmarshal_int64_nearest_delta2(dst: &mut [i64], src: &[u8], first_value: i64) -> Result<()> {
    let items_count = dst.len();
    if items_count < 2 {
        bail!("itemsCount must be greater than 1; got {items_count}");
    }
    dst[0] = first_value;
    // The first delta is encoded as delta2 for the zero delta before it.
    let rest = varint::decode::<{ mode::DELTA2 }>(&mut dst[1..], src, State { v: first_value, d: 0 });
    check_rest(rest, src, items_count)
}

fn check_rest(rest: Result<&[u8]>, src: &[u8], items_count: usize) -> Result<()> {
    let tail =
        rest.with_context(|| format!("cannot unmarshal nearest delta from {} bytes; src={:X}", src.len(), Hex(src)))?;
    if !tail.is_empty() {
        bail!(
            "unexpected tail left after unmarshaling {items_count} items from {} bytes; tail size={}; src={:X}; tail={:X}",
            src.len(),
            tail.len(),
            Hex(src),
            Hex(tail)
        );
    }
    Ok(())
}

fn bits_len(v: i64) -> u8 {
    (64 - v.unsigned_abs().leading_zeros()) as u8
}

/// Returns the nearest value for `next - prev` with the given `precision_bits`
/// and the number of zeroed trailing bits in the returned delta.
fn nearest_delta(next: i64, prev: i64, precision_bits: u8, prev_trailing_zeros: u8) -> (i64, u8) {
    let d = next.wrapping_sub(prev);
    if d == 0 {
        return (0, prev_trailing_zeros.saturating_sub(1));
    }
    let origin_bits = bits_len(next);
    if origin_bits <= precision_bits {
        // Cannot zero trailing bits for the given precision_bits.
        return (d, prev_trailing_zeros.saturating_sub(1));
    }
    // origin_bits > precision_bits. May zero trailing bits in d.
    let trailing_zeros = origin_bits - precision_bits;
    if trailing_zeros > prev_trailing_zeros + 4 {
        // Probably counter reset. Return d with full precision.
        return (d, prev_trailing_zeros + 2);
    }
    if trailing_zeros + 4 < prev_trailing_zeros {
        // Probably counter reset. Return d with full precision.
        return (d, prev_trailing_zeros - 2);
    }
    // Zero trailing bits in the absolute value of d.
    let nd = (d.unsigned_abs() & (u64::MAX << trailing_zeros)) as i64;
    (if d < 0 { nd.wrapping_neg() } else { nd }, trailing_zeros)
}

fn get_trailing_zeros(v: i64, precision_bits: u8) -> u8 {
    bits_len(v).saturating_sub(precision_bits)
}

#[cfg(test)]
mod tests;
