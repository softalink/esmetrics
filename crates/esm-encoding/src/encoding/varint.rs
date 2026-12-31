//! Arrays of varints, optionally combined with delta and delta-of-delta coding in a single pass.
use std::fmt;

use anyhow::{Result, anyhow, bail};

use super::int::MAX_VARINT_LEN;

/// How items map to varints. Used as a const generic parameter, so hot loops contain no mode checks.
pub(super) mod mode {
    /// `u64` items as is.
    pub const UNSIGNED: u8 = 0;
    /// Zig-zag encoded `i64` items.
    pub const SIGNED: u8 = 1;
    /// Zig-zag encoded differences between adjacent items.
    pub const DELTA: u8 = 2;
    /// Zig-zag encoded differences between adjacent deltas.
    pub const DELTA2: u8 = 3;
}

const LOW7: u64 = 0x7f7f_7f7f_7f7f_7f7f;
pub(super) const CONTINUATION: u64 = !LOW7;

#[inline(always)]
pub(super) fn zigzag(v: i64) -> u64 {
    ((v << 1) ^ (v >> 63)) as u64
}

#[inline(always)]
pub(super) fn zigzag_decode(u: u64) -> i64 {
    (u >> 1) as i64 ^ -((u & 1) as i64)
}

/// Spreads the lower 56 bits of `u` over the lower 7 bits of every byte.
#[inline(always)]
fn spread7(u: u64) -> u64 {
    let x = (u & 0x0fff_ffff) | ((u << 4) & 0x0fff_ffff_0000_0000);
    let x = (x & 0x0000_3fff_0000_3fff) | ((x << 2) & 0x3fff_0000_3fff_0000);
    (x & 0x007f_007f_007f_007f) | ((x << 1) & 0x7f00_7f00_7f00_7f00)
}

/// The inverse of [`spread7`]. The upper bit of every byte must be zero.
#[inline(always)]
pub(super) fn gather7(x: u64) -> u64 {
    let x = (x & 0x007f_007f_007f_007f) | ((x & 0x7f00_7f00_7f00_7f00) >> 1);
    let x = (x & 0x0000_3fff_0000_3fff) | ((x & 0x3fff_0000_3fff_0000) >> 2);
    (x & 0x0fff_ffff) | ((x & 0x0fff_ffff_0000_0000) >> 4)
}

/// Stores varint-encoded `u` at the beginning of `dst` and returns its size.
#[inline(always)]
pub(super) fn put_varint(dst: &mut [u8; MAX_VARINT_LEN], u: u64) -> usize {
    // SAFETY: dst is valid for writing MAX_VARINT_LEN bytes.
    unsafe { put_varint_ptr(dst.as_mut_ptr(), u) }
}

/// Stores varint-encoded `u` at `dst` and returns its size.
///
/// # Safety
///
/// `dst` must be valid for writing `MAX_VARINT_LEN` bytes, since bytes after the varint may be overwritten.
#[inline(always)]
pub(super) unsafe fn put_varint_ptr(dst: *mut u8, mut u: u64) -> usize {
    // SAFETY: at most MAX_VARINT_LEN bytes are written: 64 bits take at most 10 groups of 7 bits.
    unsafe {
        if u < 0x80 {
            *dst = u as u8;
            return 1;
        }
        if u < 1 << 56 {
            let x = spread7(u);
            let len = 8 - x.leading_zeros() as usize / 8;
            let word = x | (CONTINUATION >> (64 - 8 * (len - 1)));
            dst.cast::<[u8; 8]>().write_unaligned(word.to_le_bytes());
            return len;
        }
        let mut n = 0;
        while u >= 0x80 {
            *dst.add(n) = u as u8 | 0x80;
            u >>= 7;
            n += 1;
        }
        *dst.add(n) = u as u8;
        n + 1
    }
}

/// Number of items, which are consumed from `src` before the first varint in the given mode.
pub(super) const fn context_len(mode: u8) -> usize {
    match mode {
        mode::DELTA => 1,
        mode::DELTA2 => 2,
        _ => 0,
    }
}

/// Returns the `i`-th unsigned value to encode for `src`.
#[inline(always)]
fn encoded_item<const MODE: u8>(src: &[i64], i: usize) -> u64 {
    match MODE {
        mode::UNSIGNED => src[i] as u64,
        mode::SIGNED => zigzag(src[i]),
        mode::DELTA => zigzag(src[i + 1].wrapping_sub(src[i])),
        _ => {
            let d1 = src[i + 1].wrapping_sub(src[i]);
            zigzag(src[i + 2].wrapping_sub(src[i + 1]).wrapping_sub(d1))
        }
    }
}

/// Appends `src.len() - context_len(MODE)` varints to `dst`.
pub(super) fn encode<const MODE: u8>(dst: &mut Vec<u8>, src: &[i64]) {
    #[cfg(target_arch = "x86_64")]
    if src.len() >= super::varint_avx2::MIN_ITEMS && crate::simd::has_avx2() {
        // SAFETY: the required CPU features have been detected.
        let encoded = unsafe { super::varint_avx2::encode::<MODE>(dst, src) };
        return encode_scalar::<MODE>(dst, &src[encoded..]);
    }
    encode_scalar::<MODE>(dst, src);
}

pub(super) fn encode_scalar<const MODE: u8>(dst: &mut Vec<u8>, src: &[i64]) {
    // Encode in chunks in order to bound the reserved memory for small numbers.
    const CHUNK: usize = 64;
    let n = src.len().saturating_sub(context_len(MODE));
    for start in (0..n).step_by(CHUNK) {
        let mut buf = [0; (CHUNK + 1) * MAX_VARINT_LEN];
        let mut len = 0;
        for i in start..n.min(start + CHUNK) {
            if let Some(out) = buf[len..].first_chunk_mut() {
                len += put_varint(out, encoded_item::<MODE>(src, i));
            }
        }
        dst.extend_from_slice(&buf[..len]);
    }
}

/// Values needed for restoring the next item from its delta.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct State {
    /// The previous item.
    pub v: i64,
    /// The previous delta.
    pub d: i64,
}

impl State {
    /// Returns the item for the decoded varint `u`.
    #[inline(always)]
    pub(super) fn next<const MODE: u8>(&mut self, u: u64) -> i64 {
        match MODE {
            mode::UNSIGNED => u as i64,
            mode::SIGNED => zigzag_decode(u),
            mode::DELTA => {
                self.v = self.v.wrapping_add(zigzag_decode(u));
                self.v
            }
            _ => {
                self.d = self.d.wrapping_add(zigzag_decode(u));
                self.v = self.v.wrapping_add(self.d);
                self.v
            }
        }
    }
}

/// Decodes `dst.len()` items from `src` and returns the remaining tail of `src`.
#[inline]
pub(super) fn decode<'a, const MODE: u8>(dst: &mut [i64], src: &'a [u8], state: State) -> Result<&'a [u8]> {
    if src.len() < dst.len() {
        bail!("too small len(src)={}; it must be bigger or equal to len(dst)={}", src.len(), dst.len());
    }
    #[cfg(target_arch = "x86_64")]
    if dst.len() >= super::varint_avx2::MIN_ITEMS && crate::simd::has_avx2() {
        // SAFETY: the required CPU features have been detected.
        let (items, bytes, state) = unsafe { super::varint_avx2::decode::<MODE>(dst, src, state) };
        return decode_scalar::<MODE>(&mut dst[items..], src, bytes, state);
    }
    decode_scalar::<MODE>(dst, src, 0, state)
}

/// Decodes `dst.len()` items from `src[idx..]`. This is the only place that reports invalid input.
pub(super) fn decode_scalar<'a, const MODE: u8>(
    dst: &mut [i64],
    src: &'a [u8],
    mut idx: usize,
    mut state: State,
) -> Result<&'a [u8]> {
    for x in dst {
        let u = match src.get(idx) {
            Some(&b) if b < 0x80 => {
                idx += 1;
                u64::from(b)
            }
            _ => {
                let (u, n) = decode_multi_byte(&src[idx..]).ok_or_else(|| varint_error::<MODE>(&src[idx..]))?;
                idx += n;
                u
            }
        };
        *x = state.next::<MODE>(u);
    }
    Ok(&src[idx..])
}

/// Returns the varint from the beginning of `src` and its size.
#[inline(always)]
pub(super) fn decode_multi_byte(src: &[u8]) -> Option<(u64, usize)> {
    if let Some(word) = src.first_chunk() {
        let word = u64::from_le_bytes(*word);
        let stops = !word & CONTINUATION;
        if stops != 0 {
            // Keep all the bits up to the lowest stop bit.
            return Some((gather7(word & (stops ^ (stops - 1)) & LOW7), stops.trailing_zeros() as usize / 8 + 1));
        }
    }
    super::int::unmarshal_var_uint64(src)
}

/// Describes why there is no valid varint at the beginning of `src`.
#[cold]
fn varint_error<const MODE: u8>(src: &[u8]) -> anyhow::Error {
    let name = if MODE == mode::UNSIGNED { "varuint" } else { "varint" };
    let Some(last) = src.iter().position(|&b| b < 0x80) else {
        return match src.len() {
            0 => anyhow!("cannot unmarshal {name} from empty data"),
            n @ (1 | 2) => anyhow!("unexpected end of encoded {name} at byte {n}; src={}", Hex(src)),
            _ => anyhow!("unexpected end of encoded varint; src={}", Hex(src)),
        };
    };
    let src = Hex(&src[..=last]);
    if last < MAX_VARINT_LEN {
        return anyhow!("too big encoded {name}; src={src}");
    }
    let size = last + 1;
    anyhow!("too long encoded {name}; the maximum allowed length is 10 bytes; got {size} bytes; src={src}")
}

/// Formats bytes like `%x` and `%X` in Go.
pub(super) struct Hex<'a>(pub &'a [u8]);

impl fmt::Display for Hex<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.iter().try_for_each(|b| write!(f, "{b:02x}"))
    }
}

impl fmt::UpperHex for Hex<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.iter().try_for_each(|b| write!(f, "{b:02X}"))
    }
}

/// Views `u64` items as `i64`, so both share the same code.
fn as_int64s(us: &[u64]) -> &[i64] {
    // SAFETY: u64 and i64 have the same layout, and all the bit patterns are valid.
    unsafe { std::slice::from_raw_parts(us.as_ptr().cast(), us.len()) }
}

fn as_int64s_mut(us: &mut [u64]) -> &mut [i64] {
    // SAFETY: u64 and i64 have the same layout, and all the bit patterns are valid.
    unsafe { std::slice::from_raw_parts_mut(us.as_mut_ptr().cast(), us.len()) }
}

/// Appends zig-zag varint encoded `vs` to `dst`.
pub fn marshal_var_int64s(dst: &mut Vec<u8>, vs: &[i64]) {
    encode::<{ mode::SIGNED }>(dst, vs);
}

/// Appends varint encoded `us` to `dst`.
pub fn marshal_var_uint64s(dst: &mut Vec<u8>, us: &[u64]) {
    encode::<{ mode::UNSIGNED }>(dst, as_int64s(us));
}

/// Fills `dst` with zig-zag varints from `src` and returns the remaining tail of `src`.
///
/// The contents of `dst` are unspecified on error.
pub fn unmarshal_var_int64s<'a>(dst: &mut [i64], src: &'a [u8]) -> Result<&'a [u8]> {
    decode::<{ mode::SIGNED }>(dst, src, State::default())
}

/// Fills `dst` with varints from `src` and returns the remaining tail of `src`.
///
/// The contents of `dst` are unspecified on error.
pub fn unmarshal_var_uint64s<'a>(dst: &mut [u64], src: &'a [u8]) -> Result<&'a [u8]> {
    decode::<{ mode::UNSIGNED }>(as_int64s_mut(dst), src, State::default())
}

#[cfg(test)]
mod tests;
