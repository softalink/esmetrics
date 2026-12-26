//! The single-pass parser of well-formed lines.
use super::{Field, Rows, Tag, slow};

/// A bit mask of the bytes of `chunk` the line parser has to stop at.
#[cfg(target_arch = "x86_64")]
#[inline]
fn delimiter_mask(chunk: &[u8; 64]) -> u64 {
    use std::arch::x86_64::*;
    let mut mask = 0u64;
    for i in 0..4 {
        // SAFETY: SSE2 is part of x86_64, and the unaligned load reads 16 bytes inside `chunk`.
        let bits = unsafe {
            let v = _mm_loadu_si128(chunk.as_ptr().add(i * 16).cast());
            let eq = |x: __m128i, c: u8| _mm_cmpeq_epi8(x, _mm_set1_epi8(c as i8));
            // `v | 2` maps both ' ' (0x20) and '"' (0x22) to '"'.
            let a = _mm_or_si128(eq(_mm_or_si128(v, _mm_set1_epi8(2)), b'"'), eq(v, b','));
            let b = _mm_or_si128(eq(v, b'='), eq(v, b'\n'));
            let c = _mm_or_si128(_mm_or_si128(a, b), eq(v, b'\\'));
            _mm_movemask_epi8(c) as u32
        };
        mask |= u64::from(bits) << (i * 16);
    }
    mask
}

#[cfg(not(target_arch = "x86_64"))]
#[inline]
fn delimiter_mask(chunk: &[u8; 64]) -> u64 {
    chunk
        .iter()
        .enumerate()
        .fold(0, |m, (i, &c)| m | (u64::from(matches!(c, b' ' | b',' | b'=' | b'\n' | b'\\' | b'"')) << i))
}

/// Iterates over the positions of the delimiters of a buffer.
pub(super) struct Scanner<'a> {
    s: &'a [u8],
    /// The position of the chunk described by `mask`.
    base: usize,
    mask: u64,
}

impl<'a> Scanner<'a> {
    pub(super) fn new(s: &'a [u8]) -> Self {
        let mut scanner = Self { s, base: 0, mask: 0 };
        scanner.load();
        scanner
    }

    #[inline]
    fn load(&mut self) {
        let rest = self.s.get(self.base..).unwrap_or_default();
        self.mask = match rest.first_chunk::<64>() {
            Some(chunk) => delimiter_mask(chunk),
            None => {
                let mut chunk = [0u8; 64];
                chunk[..rest.len()].copy_from_slice(rest);
                delimiter_mask(&chunk)
            }
        };
    }

    /// Drops the delimiters before `pos`, which never decreases.
    #[inline]
    fn seek(&mut self, pos: usize) {
        if pos >= self.base + 64 {
            self.base = pos & !63;
            self.load();
        }
        self.mask &= !0u64 << (pos - self.base);
    }

    /// Returns the next delimiter and its position, or `(len, b'\n')` at the end.
    #[inline]
    fn next(&mut self) -> (usize, u8) {
        while self.mask == 0 {
            self.base += 64;
            if self.base >= self.s.len() {
                return (self.s.len(), b'\n');
            }
            self.load();
        }
        let p = self.base + self.mask.trailing_zeros() as usize;
        self.mask &= self.mask - 1;
        (p, self.s[p])
    }
}

/// Parses the line starting at `start` and returns the position of the next line.
/// Returns `None` for any line that isn't plainly well-formed; the caller then discards the
/// tags and fields added here.
#[inline]
pub(super) fn parse_line<'a>(sc: &mut Scanner<'a>, start: usize, rows: &mut Rows<'a>) -> Option<usize> {
    let s = sc.s;
    sc.seek(start);
    if s[start] == b'#' {
        return None;
    }
    let (mut p, mut c) = sc.next();
    while c == b'=' {
        (p, c) = sc.next();
    }
    let measurement = &s[start..p];
    while c == b',' {
        let key_start = p + 1;
        let (eq, c_eq) = sc.next();
        if c_eq != b'=' {
            return None;
        }
        (p, c) = sc.next();
        while c == b'=' {
            (p, c) = sc.next();
        }
        if c != b',' && c != b' ' {
            return None;
        }
        let tag = Tag { key: &s[key_start..eq], value: &s[eq + 1..p] };
        if !tag.key.is_empty() && !tag.value.is_empty() {
            rows.tags.push(tag);
        }
    }
    if c != b' ' {
        return None;
    }
    let mut key_start = p + 1;
    while s.get(key_start) == Some(&b' ') {
        key_start += 1;
    }
    if key_start >= s.len() {
        return None;
    }
    sc.seek(key_start);
    loop {
        let (eq, c_eq) = sc.next();
        if c_eq != b'=' || eq == key_start {
            return None;
        }
        (p, c) = sc.next();
        while c == b'=' {
            (p, c) = sc.next();
        }
        if c == b'\\' || c == b'"' {
            return None;
        }
        let mut end = p;
        // A trailing '\r' belongs to the line ending.
        if c == b'\n' && s[end - 1] == b'\r' {
            end -= 1;
        }
        rows.fields.push(Field { key: &s[key_start..eq], value: parse_value(s, eq + 1, end)? });
        match c {
            b',' => key_start = p + 1,
            b'\n' => {
                rows.push_row(measurement, 0);
                return Some(p + 1);
            }
            _ => break,
        }
    }
    let mut i = p + 1;
    while s.get(i) == Some(&b' ') {
        i += 1;
    }
    let (timestamp, end) = parse_timestamp(s, i)?;
    rows.push_row(measurement, timestamp);
    Some(end + 1)
}

/// Parses the field value `s[start..end]`; `None` for values the slow path must look at.
#[inline]
fn parse_value(s: &[u8], start: usize, end: usize) -> Option<f64> {
    // Short integers such as `58i` are decoded without a loop over their digits.
    let len = end.wrapping_sub(start + 1);
    if len.wrapping_sub(1) < 8
        && s[end - 1] == b'i'
        && let Some(chunk) = s[..end - 1].last_chunk::<8>()
    {
        // Replace the bytes before the number with zeros.
        let before = (1u64 << (8 * (8 - len) % 64)) - 1;
        let before = if len == 8 { 0 } else { before };
        let v = u64::from_le_bytes(*chunk) & !before | (0x3030_3030_3030_3030 & before);
        if let Some(n) = parse_8_digits(v.to_le_bytes()) {
            return Some(n as f64);
        }
    }
    slow::parse_field_value(&s[start..end], false).ok()
}

/// Parses eight ASCII digits, or returns `None`.
#[inline]
fn parse_8_digits(chunk: [u8; 8]) -> Option<u64> {
    let v = u64::from_le_bytes(chunk);
    let digits = v.wrapping_sub(0x3030_3030_3030_3030);
    if (digits | v.wrapping_add(0x4646_4646_4646_4646)) & 0x8080_8080_8080_8080 != 0 {
        return None;
    }
    let v = (digits * 10) + (digits >> 8);
    let v = ((v & 0x0000_00FF_0000_00FF).wrapping_mul(100 + (1_000_000 << 32))
        + ((v >> 16) & 0x0000_00FF_0000_00FF).wrapping_mul(1 + (10_000 << 32)))
        >> 32;
    Some(v)
}

/// Parses the optional timestamp starting at `start`; returns it and the end of the line.
#[inline]
fn parse_timestamp(s: &[u8], start: usize) -> Option<(i64, usize)> {
    let minus = s.get(start) == Some(&b'-');
    let first_digit = start + usize::from(minus);
    let mut i = first_digit;
    let mut n = 0u64;
    while let Some(v) = s.get(i..).and_then(<[u8]>::first_chunk::<8>).and_then(|c| parse_8_digits(*c)) {
        // At most 16 digits come this way, so this can't overflow.
        n = n * 100_000_000 + v;
        i += 8;
        if i - first_digit >= 16 {
            break;
        }
    }
    while let Some(d) = s.get(i).map(|c| c.wrapping_sub(b'0')).filter(|&d| d <= 9) {
        if i - first_digit >= 19 {
            return None;
        }
        n = n * 10 + u64::from(d);
        i += 1;
    }
    if minus && i == first_digit {
        return None;
    }
    let mut end = i;
    if s.get(end) == Some(&b'\r') {
        end += 1;
    }
    if end < s.len() && s[end] != b'\n' {
        return None;
    }
    let n = i64::try_from(n).ok()?;
    Some((if minus { -n } else { n }, end))
}
