//! Substring search optimized for short label values.

const LANES: usize = 16;

/// Returns the position of the first `needle` in `b`, like Go's `bytes.Index`.
///
/// It compares `needle` only at the positions where both its first byte and its last byte match.
/// It is faster than `libc::memmem` on values of up to a hundred bytes.
pub fn index(b: &[u8], needle: &[u8]) -> Option<usize> {
    let (&[first, ..], &[.., last]) = (needle, needle) else {
        return Some(0);
    };
    let positions = (b.len() + 1).checked_sub(needle.len())?;
    let (heads, tails) = (&b[..positions], &b[needle.len() - 1..]);
    if positions < LANES {
        return (0..positions).find(|&i| heads[i] == first && tails[i] == last && b[i..].starts_with(needle));
    }
    let mut start = 0;
    loop {
        let mut hits = eq_mask(heads[start..].first_chunk()?, first) & eq_mask(tails[start..].first_chunk()?, last);
        while hits != 0 {
            let i = start + hits.trailing_zeros() as usize;
            if b[i..].starts_with(needle) {
                return Some(i);
            }
            hits &= hits - 1;
        }
        if start == positions - LANES {
            return None;
        }
        // The last chunk may overlap the previous one.
        start = (start + LANES).min(positions - LANES);
    }
}

/// Returns the mask with bit `i` set if `chunk[i] == c`.
#[cfg(target_arch = "x86_64")]
fn eq_mask(chunk: &[u8; LANES], c: u8) -> u32 {
    use std::arch::x86_64::{_mm_cmpeq_epi8, _mm_loadu_si128, _mm_movemask_epi8, _mm_set1_epi8};
    // SAFETY: SSE2 is always available on x86_64; `chunk` is valid for an unaligned read of 16 bytes.
    unsafe {
        let eq = _mm_cmpeq_epi8(_mm_loadu_si128(chunk.as_ptr().cast()), _mm_set1_epi8(c.cast_signed()));
        _mm_movemask_epi8(eq).cast_unsigned()
    }
}

#[cfg(not(target_arch = "x86_64"))]
fn eq_mask(chunk: &[u8; LANES], c: u8) -> u32 {
    chunk.iter().enumerate().fold(0, |mask, (i, &b)| mask | (u32::from(b == c) << i))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn index_matches_a_naive_search() {
        let naive = |b: &[u8], needle: &[u8]| {
            if needle.is_empty() {
                return Some(0);
            }
            b.windows(needle.len()).position(|w| w == needle)
        };
        // Few letters, so that first and last bytes often match where the needle doesn't.
        let mut state = 0x9e37_79b9_7f4a_7c15_u64;
        let mut next = move |n: u64| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state % n
        };
        for i in 0..20_000 {
            let letters = 1 + next(4);
            let mut text = |len: u64| (0..len).map(|_| b'a' + next(letters) as u8).collect::<Vec<u8>>();
            let hay = text([0, 1, 15, 16, 17, 33, 100, 257][i % 8]);
            let needle = text(1 + i as u64 % 9);
            for needle in [&needle[..], &needle[..1], &[], &hay[hay.len() / 2..]] {
                assert_eq!(index(&hay, needle), naive(&hay, needle), "{hay:?} {needle:?}");
            }
        }
    }
}
