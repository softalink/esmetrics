//! `lib/encoding`: marshaling of integers and blocks of timestamps and values.
use std::cell::RefCell;

use anyhow::{Context, Result, anyhow, bail};

mod compress;
mod int;
mod nearest_delta;
mod scan;
mod select;
mod varint;
#[cfg(target_arch = "x86_64")]
mod varint_avx2;

pub use compress::{compress_zstd_level, decompress_zstd, decompress_zstd_limited, is_zstd, register_zstd_metrics};
pub use int::{
    marshal_bool, marshal_bytes, marshal_int16, marshal_int64, marshal_uint16, marshal_uint32, marshal_uint64,
    marshal_var_int64, marshal_var_uint64, unmarshal_bool, unmarshal_bytes, unmarshal_int16, unmarshal_int64,
    unmarshal_uint16, unmarshal_uint32, unmarshal_uint64, unmarshal_var_int64, unmarshal_var_uint64,
};
pub use varint::{marshal_var_int64s, marshal_var_uint64s, unmarshal_var_int64s, unmarshal_var_uint64s};

use int::MAX_VARINT_LEN;
use nearest_delta::{
    marshal_int64_nearest_delta, marshal_int64_nearest_delta2, unmarshal_int64_nearest_delta,
    unmarshal_int64_nearest_delta2,
};
use scan::{is_const, is_delta_const, is_gauge};
use varint::Hex;

/// The minimum block size in bytes for trying compression.
///
/// There is no sense in compressing smaller blocks.
const MIN_COMPRESSIBLE_BLOCK_SIZE: usize = 128;

thread_local! {
    /// Varints before compression and after decompression.
    static VARINTS: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
}

/// The type used for the marshaling. It is stored on disk.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(transparent)]
pub struct MarshalType(pub u8);

impl MarshalType {
    /// Used for marshaling counter timeseries.
    pub const ZSTD_NEAREST_DELTA2: Self = Self(1);
    /// Used for marshaling constantly changed time series with constant delta.
    pub const DELTA_CONST: Self = Self(2);
    /// Used for marshaling time series containing only a single constant.
    pub const CONST: Self = Self(3);
    /// Used for marshaling gauge timeseries.
    pub const ZSTD_NEAREST_DELTA: Self = Self(4);
    /// Used instead of [`Self::ZSTD_NEAREST_DELTA2`] if compression doesn't help.
    pub const NEAREST_DELTA2: Self = Self(5);
    /// Used instead of [`Self::ZSTD_NEAREST_DELTA`] if compression doesn't help.
    pub const NEAREST_DELTA: Self = Self(6);

    /// Returns true if `self` may need additional validation for silent data corruption.
    ///
    /// Other types either contain checksums or are trivial and cannot be validated.
    pub fn needs_validation(self) -> bool {
        matches!(self, Self::NEAREST_DELTA2 | Self::NEAREST_DELTA)
    }
}

/// Verifies whether `mt` is valid.
pub fn check_marshal_type(mt: MarshalType) -> Result<()> {
    if mt.0 > 6 {
        bail!("MarshalType should be in range [0..6]; got {}", mt.0);
    }
    Ok(())
}

/// Makes sure `precision_bits` is in the range `1..=64`.
pub fn check_precision_bits(precision_bits: u8) -> Result<()> {
    if !(1..=64).contains(&precision_bits) {
        bail!("precisionBits must be in the range [1...64]; got {precision_bits}");
    }
    Ok(())
}

/// Appends marshaled non-decreasing `timestamps` to `dst`. Returns the marshal type and the first timestamp.
///
/// `precision_bits` must be in the range `1..=64`, where 1 means 50% precision,
/// while 64 means 100% precision, i.e. lossless encoding.
pub fn marshal_timestamps(dst: &mut Vec<u8>, timestamps: &[i64], precision_bits: u8) -> (MarshalType, i64) {
    marshal_int64_array(dst, timestamps, precision_bits)
}

/// Appends `items_count` timestamps unmarshaled from `src` to `dst`. On error `dst` keeps its original contents.
///
/// `first_timestamp` must be the timestamp returned from [`marshal_timestamps`].
pub fn unmarshal_timestamps(
    dst: &mut Vec<i64>,
    src: &[u8],
    mt: MarshalType,
    first_timestamp: i64,
    items_count: usize,
) -> Result<()> {
    append_items(dst, items_count, |items| unmarshal_timestamps_to(items, src, mt, first_timestamp))
}

/// Fills `dst` with timestamps unmarshaled from `src`. The contents of `dst` are unspecified on error.
///
/// `first_timestamp` must be the timestamp returned from [`marshal_timestamps`].
pub fn unmarshal_timestamps_to(dst: &mut [i64], src: &[u8], mt: MarshalType, first_timestamp: i64) -> Result<()> {
    let items_count = dst.len();
    unmarshal_int64_array(dst, src, mt, first_timestamp)
        .with_context(|| format!("cannot unmarshal {items_count} timestamps from len(src)={} bytes", src.len()))
}

/// Appends marshaled `values` to `dst`. Returns the marshal type and the first value.
///
/// See [`marshal_timestamps`] for the meaning of `precision_bits`.
pub fn marshal_values(dst: &mut Vec<u8>, values: &[i64], precision_bits: u8) -> (MarshalType, i64) {
    marshal_int64_array(dst, values, precision_bits)
}

/// Appends `items_count` values unmarshaled from `src` to `dst`. On error `dst` keeps its original contents.
///
/// `first_value` must be the value returned from [`marshal_values`].
pub fn unmarshal_values(
    dst: &mut Vec<i64>,
    src: &[u8],
    mt: MarshalType,
    first_value: i64,
    items_count: usize,
) -> Result<()> {
    append_items(dst, items_count, |items| unmarshal_values_to(items, src, mt, first_value))
}

/// Fills `dst` with values unmarshaled from `src`. The contents of `dst` are unspecified on error.
///
/// `first_value` must be the value returned from [`marshal_values`].
pub fn unmarshal_values_to(dst: &mut [i64], src: &[u8], mt: MarshalType, first_value: i64) -> Result<()> {
    let items_count = dst.len();
    unmarshal_int64_array(dst, src, mt, first_value)
        .with_context(|| format!("cannot unmarshal {items_count} values from len(src)={} bytes", src.len()))
}

fn append_items(dst: &mut Vec<i64>, items_count: usize, fill: impl FnOnce(&mut [i64]) -> Result<()>) -> Result<()> {
    let start = dst.len();
    dst.resize(start + items_count, 0);
    let result = fill(&mut dst[start..]);
    if result.is_err() {
        dst.truncate(start);
    }
    result
}

fn marshal_int64_array(dst: &mut Vec<u8>, a: &[i64], precision_bits: u8) -> (MarshalType, i64) {
    let Some(&first_value) = a.first() else {
        vm_runtime::panicf!("BUG: a must contain at least one item");
    };
    if is_const(a) {
        return (MarshalType::CONST, first_value);
    }
    if is_delta_const(a) {
        marshal_var_int64(dst, a[1].wrapping_sub(first_value));
        return (MarshalType::DELTA_CONST, first_value);
    }
    VARINTS.with_borrow_mut(|varints| {
        varints.clear();
        let (compressed, plain) = if is_gauge(a) {
            // Gauge values are better compressed with delta encoding.
            // Increase precision bits for gauges, since they suffer more
            // from low precision bits comparing to counters.
            let precision_bits = if precision_bits < 6 { precision_bits + 2 } else { precision_bits };
            marshal_int64_nearest_delta(varints, a, precision_bits);
            (MarshalType::ZSTD_NEAREST_DELTA, MarshalType::NEAREST_DELTA)
        } else {
            // Non-gauge values, i.e. counters are better compressed with delta2 encoding.
            marshal_int64_nearest_delta2(varints, a, precision_bits);
            (MarshalType::ZSTD_NEAREST_DELTA2, MarshalType::NEAREST_DELTA2)
        };
        if varints.len() >= MIN_COMPRESSIBLE_BLOCK_SIZE && select::compress_varints(dst, varints, a.len()) {
            return (compressed, first_value);
        }
        // Ineffective compression. Store plain data.
        dst.extend_from_slice(varints);
        (plain, first_value)
    })
}

fn unmarshal_int64_array(dst: &mut [i64], src: &[u8], mt: MarshalType, first_value: i64) -> Result<()> {
    match mt {
        MarshalType::ZSTD_NEAREST_DELTA => with_decompressed(src, dst.len(), |varints| {
            unmarshal_int64_nearest_delta(dst, varints, first_value).map_err(|err| {
                anyhow!(
                    "cannot unmarshal nearest delta data after zstd decompression: {err:#}; src_zstd={:X}",
                    Hex(src)
                )
            })
        }),
        MarshalType::ZSTD_NEAREST_DELTA2 => with_decompressed(src, dst.len(), |varints| {
            unmarshal_int64_nearest_delta2(dst, varints, first_value).map_err(|err| {
                anyhow!(
                    "cannot unmarshal nearest delta2 data after zstd decompression: {err:#}; src_zstd={:X}",
                    Hex(src)
                )
            })
        }),
        MarshalType::NEAREST_DELTA => {
            unmarshal_int64_nearest_delta(dst, src, first_value).context("cannot unmarshal nearest delta data")
        }
        MarshalType::NEAREST_DELTA2 => {
            unmarshal_int64_nearest_delta2(dst, src, first_value).context("cannot unmarshal nearest delta2 data")
        }
        MarshalType::CONST => {
            if !src.is_empty() {
                bail!("unexpected data left in const encoding: {} bytes", src.len());
            }
            dst.fill(first_value);
            Ok(())
        }
        MarshalType::DELTA_CONST => {
            let (d, n) =
                unmarshal_var_int64(src).ok_or_else(|| anyhow!("cannot unmarshal delta value for delta const"))?;
            if n < src.len() {
                bail!("unexpected trailing data after delta const (d={d}): {} bytes", src.len() - n);
            }
            let mut v = first_value;
            for x in dst {
                *x = v;
                v = v.wrapping_add(d);
            }
            Ok(())
        }
        MarshalType(mt) => bail!("unknown MarshalType={mt}"),
    }
}

/// Calls `f` for the decompressed `src`, which holds varints for `items_count` items.
fn with_decompressed(src: &[u8], items_count: usize, f: impl FnOnce(&[u8]) -> Result<()>) -> Result<()> {
    // Decoders may check the window size, which can exceed the size of the decompressed data.
    // Go encoders use windows up to 8MiB, so a corrupted block makes the decoder allocate up to 8MiB of memory.
    const MAX_WINDOW_SIZE: usize = 8 << 20;
    // Every item occupies up to MAX_VARINT_LEN bytes. A larger result means that the input is corrupted or hostile.
    let max_size = MAX_WINDOW_SIZE.max(items_count.saturating_mul(MAX_VARINT_LEN));
    VARINTS.with_borrow_mut(|varints| {
        varints.clear();
        decompress_zstd_limited(varints, src, max_size).context("cannot decompress zstd data")?;
        f(varints)
    })
}

/// Makes sure the first item in `a` is `v_min`, the last item in `a` is `v_max`
/// and all the items in `a` are non-decreasing. `a` is fixed accordingly if this isn't the case.
pub fn ensure_non_decreasing_sequence(a: &mut [i64], v_min: i64, v_max: i64) {
    if v_max < v_min {
        vm_runtime::panicf!("BUG: vMax cannot be smaller than vMin; got {v_max} vs {v_min}");
    }
    let Some(first) = a.first_mut() else {
        return;
    };
    *first = v_min;
    let mut prev = v_min;
    for v in a.iter_mut() {
        prev = prev.max(*v);
        *v = prev;
    }
    if let Some((last, head)) = a.split_last_mut()
        && *last != v_max
    {
        *last = v_max;
        head.iter_mut().rev().take_while(|v| **v > v_max).for_each(|v| *v = v_max);
    }
}

fn get_compress_level(items_count: usize) -> i32 {
    match items_count {
        0..=64 => 1,
        65..=256 => 2,
        257..=1024 => 3,
        1025..=4096 => 4,
        _ => 5,
    }
}

#[cfg(test)]
mod tests;
