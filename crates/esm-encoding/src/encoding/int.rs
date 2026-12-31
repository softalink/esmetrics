//! Fixed-size integers, single varints, bools and length-prefixed bytes.
use super::varint::{put_varint, zigzag, zigzag_decode};

/// The maximum size of a varint-encoded 64-bit integer.
pub(super) const MAX_VARINT_LEN: usize = 10;

/// Returns the first `N` bytes of `src`. Panics if `src` is shorter, like the Go code does.
#[inline]
fn head<const N: usize>(src: &[u8]) -> [u8; N] {
    match src.first_chunk() {
        Some(b) => *b,
        None => esm_runtime::panicf!("BUG: cannot read {N} bytes from {} bytes", src.len()),
    }
}

/// Appends big-endian `u` to `dst`.
#[inline]
pub fn marshal_uint16(dst: &mut Vec<u8>, u: u16) {
    dst.extend_from_slice(&u.to_be_bytes());
}

/// Returns the value stored by [`marshal_uint16`]. `src` must contain at least 2 bytes.
#[inline]
pub fn unmarshal_uint16(src: &[u8]) -> u16 {
    u16::from_be_bytes(head(src))
}

/// Appends big-endian `u` to `dst`.
#[inline]
pub fn marshal_uint32(dst: &mut Vec<u8>, u: u32) {
    dst.extend_from_slice(&u.to_be_bytes());
}

/// Returns the value stored by [`marshal_uint32`]. `src` must contain at least 4 bytes.
#[inline]
pub fn unmarshal_uint32(src: &[u8]) -> u32 {
    u32::from_be_bytes(head(src))
}

/// Appends big-endian `u` to `dst`.
#[inline]
pub fn marshal_uint64(dst: &mut Vec<u8>, u: u64) {
    dst.extend_from_slice(&u.to_be_bytes());
}

/// Returns the value stored by [`marshal_uint64`]. `src` must contain at least 8 bytes.
#[inline]
pub fn unmarshal_uint64(src: &[u8]) -> u64 {
    u64::from_be_bytes(head(src))
}

/// Appends big-endian zig-zag encoded `v` to `dst`.
#[inline]
pub fn marshal_int16(dst: &mut Vec<u8>, v: i16) {
    marshal_uint16(dst, ((v << 1) ^ (v >> 15)) as u16);
}

/// Returns the value stored by [`marshal_int16`]. `src` must contain at least 2 bytes.
#[inline]
pub fn unmarshal_int16(src: &[u8]) -> i16 {
    let u = unmarshal_uint16(src);
    (u >> 1) as i16 ^ -((u & 1) as i16)
}

/// Appends big-endian zig-zag encoded `v` to `dst`.
#[inline]
pub fn marshal_int64(dst: &mut Vec<u8>, v: i64) {
    marshal_uint64(dst, zigzag(v));
}

/// Returns the value stored by [`marshal_int64`]. `src` must contain at least 8 bytes.
#[inline]
pub fn unmarshal_int64(src: &[u8]) -> i64 {
    zigzag_decode(unmarshal_uint64(src))
}

/// Appends zig-zag varint encoded `v` to `dst`.
#[inline]
pub fn marshal_var_int64(dst: &mut Vec<u8>, v: i64) {
    marshal_var_uint64(dst, zigzag(v));
}

/// Returns the varint from the beginning of `src` and its size, or `None` if `src` holds no valid varint.
#[inline]
pub fn unmarshal_var_int64(src: &[u8]) -> Option<(i64, usize)> {
    unmarshal_var_uint64(src).map(|(u, n)| (zigzag_decode(u), n))
}

/// Appends varint encoded `u` to `dst`.
#[inline]
pub fn marshal_var_uint64(dst: &mut Vec<u8>, u: u64) {
    if u < 0x80 {
        dst.push(u as u8);
        return;
    }
    let mut buf = [0; MAX_VARINT_LEN];
    let n = put_varint(&mut buf, u);
    dst.extend_from_slice(&buf[..n]);
}

/// Returns the varint from the beginning of `src` and its size, or `None` if `src` holds no valid varint.
#[inline]
pub fn unmarshal_var_uint64(src: &[u8]) -> Option<(u64, usize)> {
    match *src {
        [a, ..] if a < 0x80 => Some((u64::from(a), 1)),
        [a, b, ..] if b < 0x80 => Some((u64::from(a & 0x7f) | u64::from(b) << 7, 2)),
        _ => unmarshal_var_uint64_slow(src),
    }
}

fn unmarshal_var_uint64_slow(src: &[u8]) -> Option<(u64, usize)> {
    let mut u = 0;
    for (i, &b) in src.iter().take(MAX_VARINT_LEN).enumerate() {
        if b < 0x80 {
            let overflows = i == MAX_VARINT_LEN - 1 && b > 1;
            return (!overflows).then_some((u | u64::from(b) << (7 * i), i + 1));
        }
        u |= u64::from(b & 0x7f) << (7 * i);
    }
    None
}

/// Appends `v` to `dst`.
#[inline]
pub fn marshal_bool(dst: &mut Vec<u8>, v: bool) {
    dst.push(u8::from(v));
}

/// Returns the bool from the beginning of `src`, which must be non-empty.
#[inline]
pub fn unmarshal_bool(src: &[u8]) -> bool {
    src[0] != 0
}

/// Appends `b` prefixed with its length to `dst`.
#[inline]
pub fn marshal_bytes(dst: &mut Vec<u8>, b: &[u8]) {
    marshal_var_uint64(dst, b.len() as u64);
    dst.extend_from_slice(b);
}

/// Returns the bytes stored by [`marshal_bytes`] and the consumed size, or `None` if `src` is invalid.
#[inline]
pub fn unmarshal_bytes(src: &[u8]) -> Option<(&[u8], usize)> {
    let (len, start) = unmarshal_var_uint64(src)?;
    let end = start.checked_add(usize::try_from(len).ok()?)?;
    Some((src.get(start..end)?, end))
}

#[cfg(test)]
mod tests;
