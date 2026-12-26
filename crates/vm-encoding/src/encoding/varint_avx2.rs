//! AVX2 kernels for [`super::varint`].
//!
//! Both kernels stop close to the end of their input and leave the rest, including error reporting, to scalar code.
use std::arch::x86_64::*;

use super::int::MAX_VARINT_LEN;
use super::varint::{State, context_len, decode_multi_byte, mode, put_varint_ptr};

/// Shorter arrays are left to scalar code.
pub(super) const MIN_ITEMS: usize = 32;

/// Items encoded or decoded per iteration when every varint takes a single byte.
const LANES: usize = 16;

/// `COMPRESS[mask]` moves the used bytes of 8 `u16` lanes to the front.
/// The set bit of `mask` means that the corresponding lane holds a two-byte varint.
static COMPRESS: [[u8; 16]; 256] = compress_table();

const fn compress_table() -> [[u8; 16]; 256] {
    let mut table = [[0x80; 16]; 256];
    let mut mask = 0;
    while mask < 256 {
        let (mut lane, mut n) = (0, 0);
        while lane < 8 {
            table[mask][n] = 2 * lane as u8;
            n += 1;
            if mask >> lane & 1 == 1 {
                table[mask][n] = 2 * lane as u8 + 1;
                n += 1;
            }
            lane += 1;
        }
        mask += 1;
    }
    table
}

/// Describes how to decode varints from 12 bytes with the given continuation bits.
#[derive(Clone, Copy)]
struct Expand {
    /// Moves every varint to its own `u32` lane. Lanes above `items` are zeroed.
    shuffle: [u8; 16],
    /// The number of decoded varints. Zero means that the first varint is longer than 3 bytes.
    items: u8,
    /// The number of consumed bytes.
    bytes: u8,
}

/// Up to 4 varints with up to 3 bytes per varint, by the continuation bits of 12 bytes.
static EXPAND: [Expand; 4096] = expand_table();

const fn expand_table() -> [Expand; 4096] {
    let mut table = [Expand { shuffle: [0x80; 16], items: 0, bytes: 0 }; 4096];
    let mut mask = 0;
    while mask < 4096 {
        let e = &mut table[mask];
        while e.items < 4 {
            // Bits above the 12th are zero, which looks like a stop bit, so check the length below.
            let len = ((mask >> e.bytes) as u32).trailing_ones() as u8 + 1;
            if len > 3 || e.bytes + len > 12 {
                break;
            }
            let mut i = 0;
            while i < len {
                e.shuffle[(4 * e.items + i) as usize] = e.bytes + i;
                i += 1;
            }
            e.items += 1;
            e.bytes += len;
        }
        mask += 1;
    }
    table
}

/// Loads 4 items starting at `src[i]`.
///
/// # Safety
///
/// `i + 4 <= src.len()`
#[target_feature(enable = "avx2")]
#[inline]
unsafe fn load(src: &[i64], i: usize) -> __m256i {
    debug_assert!(i + 4 <= src.len());
    // SAFETY: guaranteed by the caller; unaligned loads are allowed.
    unsafe { _mm256_loadu_si256(src.as_ptr().add(i).cast()) }
}

/// Returns 4 unsigned values to encode starting from the `i`-th one.
///
/// # Safety
///
/// `i + 4 + context_len(MODE) <= src.len()`
#[target_feature(enable = "avx2")]
#[inline]
unsafe fn encoded_items<const MODE: u8>(src: &[i64], i: usize) -> __m256i {
    // SAFETY: guaranteed by the caller.
    let d = unsafe {
        match MODE {
            mode::UNSIGNED => return load(src, i),
            mode::SIGNED => load(src, i),
            mode::DELTA => _mm256_sub_epi64(load(src, i + 1), load(src, i)),
            _ => {
                let mid = load(src, i + 1);
                _mm256_sub_epi64(_mm256_sub_epi64(load(src, i + 2), mid), _mm256_sub_epi64(mid, load(src, i)))
            }
        }
    };
    _mm256_xor_si256(_mm256_slli_epi64::<1>(d), _mm256_cmpgt_epi64(_mm256_setzero_si256(), d))
}

/// Packs values below `1 << 16` from 64-bit to 16-bit lanes.
#[target_feature(enable = "avx2")]
#[inline]
fn pack_u16(a: __m256i, b: __m256i) -> __m128i {
    let ab = _mm256_packus_epi32(a, b); // a0 0 a1 0 b0 0 b1 0 | a2 0 a3 0 b2 0 b3 0
    let ab = _mm256_packus_epi32(ab, ab); // a0 a1 b0 b1 .. | a2 a3 b2 b3 ..
    _mm_unpacklo_epi32(_mm256_castsi256_si128(ab), _mm256_extracti128_si256::<1>(ab))
}

/// Stores 8 values below `1 << 14` as one- and two-byte varints and returns the stored size.
///
/// # Safety
///
/// `dst` must be valid for writing 16 bytes.
#[target_feature(enable = "avx2")]
#[inline]
unsafe fn put_short_varints(dst: *mut u8, u: __m128i) -> usize {
    let is_long = _mm_cmpgt_epi16(u, _mm_set1_epi16(0x7f));
    let low = _mm_and_si128(u, _mm_set1_epi16(0x7f));
    let high = _mm_and_si128(_mm_slli_epi16::<1>(u), _mm_set1_epi16(0x7f00));
    let bytes = _mm_or_si128(_mm_or_si128(low, high), _mm_and_si128(is_long, _mm_set1_epi16(0x80)));
    let mask = _mm_movemask_epi8(_mm_packs_epi16(is_long, _mm_setzero_si128())) as usize & 0xff;
    // SAFETY: table rows have 16 bytes; `dst` is valid according to the caller.
    unsafe {
        let shuffle = _mm_loadu_si128(COMPRESS[mask].as_ptr().cast());
        _mm_storeu_si128(dst.cast(), _mm_shuffle_epi8(bytes, shuffle));
    }
    8 + mask.count_ones() as usize
}

/// Appends varints for the leading part of `src` to `dst` and returns the number of appended varints.
#[target_feature(enable = "avx2,bmi1,bmi2")]
pub(super) fn encode<const MODE: u8>(dst: &mut Vec<u8>, src: &[i64]) -> usize {
    /// Iterations between capacity checks.
    const BLOCK: usize = 8;
    let n = src.len().saturating_sub(context_len(MODE));
    let mut i = 0;
    while i + LANES <= n {
        // Every write below stays within LANES * MAX_VARINT_LEN bytes from the start of its iteration.
        dst.reserve(BLOCK * LANES * MAX_VARINT_LEN);
        let mut len = dst.len();
        let block_end = n.min(i + BLOCK * LANES);
        while i + LANES <= block_end {
            // SAFETY: i + LANES + context_len(MODE) <= src.len(). The space for all the writes is reserved above.
            unsafe {
                let out = dst.as_mut_ptr().add(len);
                let u = [
                    encoded_items::<MODE>(src, i),
                    encoded_items::<MODE>(src, i + 4),
                    encoded_items::<MODE>(src, i + 8),
                    encoded_items::<MODE>(src, i + 12),
                ];
                let any = _mm256_or_si256(_mm256_or_si256(u[0], u[1]), _mm256_or_si256(u[2], u[3]));
                len += if _mm256_testz_si256(any, _mm256_set1_epi64x(!0x7f)) == 1 {
                    let bytes = _mm_packus_epi16(pack_u16(u[0], u[1]), pack_u16(u[2], u[3]));
                    _mm_storeu_si128(out.cast(), bytes);
                    LANES
                } else if _mm256_testz_si256(any, _mm256_set1_epi64x(!0x3fff)) == 1 {
                    let half = put_short_varints(out, pack_u16(u[0], u[1]));
                    half + put_short_varints(out.add(half), pack_u16(u[2], u[3]))
                } else {
                    let mut items = [0u64; LANES];
                    for (k, x) in u.into_iter().enumerate() {
                        _mm256_storeu_si256(items.as_mut_ptr().add(4 * k).cast(), x);
                    }
                    items.iter().fold(0, |size, &x| size + put_varint_ptr(out.add(size), x))
                };
            }
            i += LANES;
        }
        // SAFETY: the first `len` bytes are initialized and fit the capacity.
        unsafe { dst.set_len(len) };
    }
    i
}

/// Zig-zag decodes unsigned 16-bit lanes.
#[target_feature(enable = "avx2")]
#[inline]
fn zigzag_decode_epi16(u: __m256i) -> __m256i {
    let sign = _mm256_sub_epi16(_mm256_setzero_si256(), _mm256_and_si256(u, _mm256_set1_epi16(1)));
    _mm256_xor_si256(_mm256_srli_epi16::<1>(u), sign)
}

/// Returns prefix sums of 16-bit lanes.
#[target_feature(enable = "avx2")]
#[inline]
fn prefix_sum_epi16(x: __m256i) -> __m256i {
    let x = _mm256_add_epi16(x, _mm256_slli_si256::<2>(x));
    let x = _mm256_add_epi16(x, _mm256_slli_si256::<4>(x));
    let x = _mm256_add_epi16(x, _mm256_slli_si256::<8>(x));
    // Add the last sum of the lower half to all the items of the upper half.
    let low = _mm256_permute2x128_si256::<0x08>(x, x);
    _mm256_add_epi16(x, _mm256_shuffle_epi8(low, _mm256_set1_epi16(0x0f0e)))
}

/// Returns prefix sums of 32-bit lanes.
#[target_feature(enable = "avx2")]
#[inline]
fn prefix_sum_epi32(x: __m128i) -> __m128i {
    let x = _mm_add_epi32(x, _mm_slli_si128::<4>(x));
    _mm_add_epi32(x, _mm_slli_si128::<8>(x))
}

/// Restores items from 16 one-byte varints.
///
/// # Safety
///
/// `dst` must be valid for writing 16 items.
#[target_feature(enable = "avx2")]
#[inline]
unsafe fn restore16<const MODE: u8>(dst: *mut i64, bytes: __m128i, state: &mut State) {
    // Sums fit 16 bits: |delta| <= 64, |sum of 16 deltas| <= 1024, |sum of 16 sums| <= 64 * 136.
    let u = _mm256_cvtepu8_epi16(bytes);
    let mut base = _mm256_setzero_si256();
    let mut step = _mm256_setzero_si256();
    let x = match MODE {
        mode::UNSIGNED => u,
        mode::SIGNED => zigzag_decode_epi16(u),
        mode::DELTA => {
            base = _mm256_set1_epi64x(state.v);
            prefix_sum_epi16(zigzag_decode_epi16(u))
        }
        _ => {
            let State { v, d } = *state;
            let (d2, d4) = (d.wrapping_mul(2), d.wrapping_mul(4));
            base = _mm256_add_epi64(_mm256_set1_epi64x(v), _mm256_set_epi64x(d4, d2.wrapping_add(d), d2, d));
            step = _mm256_set1_epi64x(d4);
            let deltas = prefix_sum_epi16(zigzag_decode_epi16(u));
            state.d = d.wrapping_add(i64::from(_mm256_extract_epi16::<15>(deltas) as i16));
            prefix_sum_epi16(deltas)
        }
    };
    let (low, high) = (_mm256_castsi256_si128(x), _mm256_extracti128_si256::<1>(x));
    let parts = [low, _mm_unpackhi_epi64(low, low), high, _mm_unpackhi_epi64(high, high)];
    for (k, part) in parts.into_iter().enumerate() {
        // SAFETY: k < 4, so the store is within 16 items.
        unsafe {
            _mm256_storeu_si256(dst.add(4 * k).cast(), _mm256_add_epi64(base, _mm256_cvtepi16_epi64(part)));
        }
        base = _mm256_add_epi64(base, step);
    }
    if matches!(MODE, mode::DELTA | mode::DELTA2) {
        // SAFETY: the item has been stored above.
        state.v = unsafe { *dst.add(LANES - 1) };
    }
}

/// Restores `items` items from varints that take up to 3 bytes and are already moved to 32-bit lanes.
///
/// # Safety
///
/// `dst` must be valid for writing 4 items, and `items` must be in the range `1..=4`.
#[target_feature(enable = "avx2")]
#[inline]
unsafe fn restore4<const MODE: u8>(dst: *mut i64, x: __m128i, items: usize, state: &mut State) {
    // Drop continuation bits: xxxxxxx.yyyyyyy.zzzzzzz => zzzzzzzyyyyyyyxxxxxxx
    let u = _mm_or_si128(
        _mm_and_si128(x, _mm_set1_epi32(0x7f)),
        _mm_or_si128(
            _mm_and_si128(_mm_srli_epi32::<1>(x), _mm_set1_epi32(0x7f << 7)),
            _mm_and_si128(_mm_srli_epi32::<2>(x), _mm_set1_epi32(0x7f << 14)),
        ),
    );
    // Sums of up to 10 numbers below 1 << 20 fit 32 bits.
    let sign = _mm_sub_epi32(_mm_setzero_si128(), _mm_and_si128(u, _mm_set1_epi32(1)));
    let signed = _mm_xor_si128(_mm_srli_epi32::<1>(u), sign);
    let (base, x) = match MODE {
        mode::UNSIGNED => (_mm256_setzero_si256(), u),
        mode::SIGNED => (_mm256_setzero_si256(), signed),
        mode::DELTA => (_mm256_set1_epi64x(state.v), prefix_sum_epi32(signed)),
        _ => {
            let State { v, d } = *state;
            let v1 = v.wrapping_add(d);
            let v2 = v1.wrapping_add(d);
            let v3 = v2.wrapping_add(d);
            let deltas = prefix_sum_epi32(signed);
            // Unused lanes are zero, so the last lane holds the sum of all the deltas.
            state.d = d.wrapping_add(i64::from(_mm_extract_epi32::<3>(deltas)));
            (_mm256_set_epi64x(v3.wrapping_add(d), v3, v2, v1), prefix_sum_epi32(deltas))
        }
    };
    // SAFETY: guaranteed by the caller.
    unsafe {
        _mm256_storeu_si256(dst.cast(), _mm256_add_epi64(base, _mm256_cvtepi32_epi64(x)));
        if matches!(MODE, mode::DELTA | mode::DELTA2) {
            state.v = *dst.add(items - 1);
        }
    }
}

/// Decodes the leading part of `dst` from `src`.
///
/// Returns the number of decoded items, the number of consumed bytes and the state after the last decoded item.
#[target_feature(enable = "avx2,bmi1,bmi2")]
pub(super) fn decode<const MODE: u8>(dst: &mut [i64], src: &[u8], mut state: State) -> (usize, usize, State) {
    let (mut i, mut pos) = (0, 0);
    while i + LANES <= dst.len() && pos + 16 <= src.len() {
        // SAFETY: at least LANES items may be written at `out`, and at least 16 bytes may be read at `src[pos]`.
        unsafe {
            let out = dst.as_mut_ptr().add(i);
            let bytes = _mm_loadu_si128(src.as_ptr().add(pos).cast());
            let mask = _mm_movemask_epi8(bytes) as usize;
            if mask == 0 {
                restore16::<MODE>(out, bytes, &mut state);
                i += LANES;
                pos += LANES;
                continue;
            }
            let e = &EXPAND[mask & 0xfff];
            if e.items > 0 {
                let x = _mm_shuffle_epi8(bytes, _mm_loadu_si128(e.shuffle.as_ptr().cast()));
                restore4::<MODE>(out, x, usize::from(e.items), &mut state);
                i += usize::from(e.items);
                pos += usize::from(e.bytes);
                continue;
            }
        }
        // Long varints usually go in series.
        for _ in 0..4 {
            let Some((u, n)) = decode_multi_byte(&src[pos..]) else {
                // Let the scalar code report the error.
                return (i, pos, state);
            };
            dst[i] = state.next::<MODE>(u);
            i += 1;
            pos += n;
        }
    }
    (i, pos, state)
}
