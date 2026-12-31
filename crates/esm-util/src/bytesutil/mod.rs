//! `lib/bytesutil`.
mod bytebuffer;
mod fast_cache;
mod find;
mod internstring;
mod memchr;
mod prehashed;

use std::borrow::Cow;

pub use bytebuffer::{ByteBuffer, ByteBufferPool, Reader};
pub use fast_cache::{FastStringMatcher, FastStringTransformer};
pub use find::index;
pub use internstring::{
    CACHE_EXPIRE_DURATION, DISABLE_CACHE, INTERN_STRING_MAX_LEN, intern_bytes, intern_string, itoa,
};
pub use memchr::{memchr, memrchr};

/// Resizes `b` to `n` bytes, keeping the contents. The capacity is rounded to the next power of 2
/// when a reallocation is needed. New bytes are zero.
pub fn resize_with_copy_may_overallocate(b: &mut Vec<u8>, n: usize) {
    if n > b.capacity() {
        b.reserve_exact(round_to_nearest_pow2(n) - b.len());
    }
    b.resize(n, 0);
}

/// Resizes `b` to `n` bytes, keeping the contents and allocating exactly `n` bytes if needed.
pub fn resize_with_copy_no_overallocate(b: &mut Vec<u8>, n: usize) {
    if n > b.capacity() {
        // Always a new buffer, as in Go: `reserve_exact` could grow the old one in place.
        let mut new = Vec::with_capacity(n);
        new.extend_from_slice(b);
        *b = new;
    }
    b.resize(n, 0);
}

/// Like [`resize_with_copy_may_overallocate`], but the old contents may be discarded.
pub fn resize_no_copy_may_overallocate(b: &mut Vec<u8>, n: usize) {
    if n > b.capacity() {
        *b = Vec::with_capacity(round_to_nearest_pow2(n));
    }
    b.resize(n, 0);
}

/// Like [`resize_with_copy_no_overallocate`], but the old contents may be discarded.
pub fn resize_no_copy_no_overallocate(b: &mut Vec<u8>, n: usize) {
    if n > b.capacity() {
        *b = vec![0; n];
    }
    b.resize(n, 0);
}

/// Rounds `n` up to a power of 2.
fn round_to_nearest_pow2(n: usize) -> usize {
    n.next_power_of_two()
}

/// Converts `b` to a string, borrowing it if it is valid UTF-8.
pub fn to_unsafe_string(b: &[u8]) -> Cow<'_, str> {
    String::from_utf8_lossy(b)
}

/// Returns the bytes of `s` without copying.
pub fn to_unsafe_bytes(s: &str) -> &[u8] {
    s.as_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_to_nearest_pow2() {
        let f = |n: usize, expected: usize| assert_eq!(super::round_to_nearest_pow2(n), expected, "n={n}");
        f(1, 1);
        f(2, 2);
        f(3, 4);
        f(4, 4);
        f(5, 8);
        f(6, 8);
        f(7, 8);
        f(8, 8);
        f(9, 16);
        f(10, 16);
        f(16, 16);
        f(17, 32);
        f(32, 32);
        f(33, 64);
        f(64, 64);
    }

    type Resize = fn(&mut Vec<u8>, usize);

    /// The common part of the four `TestResize*` tests. Only the `NoOverallocate` ones assert that
    /// growing allocates a new buffer.
    fn check(resize: Resize, cap: fn(usize) -> usize, with_copy: bool, new_buffer_on_growth: bool) {
        for i in 0..1000 {
            let mut b = Vec::new();
            resize(&mut b, i);
            assert_eq!(b.len(), i);
            assert_eq!(b.capacity(), cap(i), "i={i}");
            let p = b.as_ptr();
            resize(&mut b, i);
            assert_eq!((b.len(), b.as_ptr(), b.capacity()), (i, p, cap(i)));
            b.clear();
            resize(&mut b, i);
            assert_eq!((b.len(), b.as_ptr(), b.capacity()), (i, p, cap(i)));
            if i > 0 {
                b[0] = 123;
                let grows = i + 1 > b.capacity();
                resize(&mut b, i + 1);
                assert_eq!(b.len(), i + 1);
                assert_eq!(b.capacity(), cap(i + 1), "i={i}");
                // The old buffer is freed after the new one is allocated, so they cannot coincide.
                if new_buffer_on_growth {
                    assert_ne!(b.as_ptr(), p, "b3 must be newly allocated for i={i}");
                }
                if with_copy {
                    assert_eq!(b[0], 123, "i={i}");
                } else if grows {
                    assert_eq!(b[0], 0);
                }
            }
        }
    }

    // `cap(ResizeNoCopyMayOverallocate(nil, 0))` is roundToNearestPow2(0), which is 0 here.
    fn pow2_cap(n: usize) -> usize {
        if n == 0 { 0 } else { n.next_power_of_two() }
    }

    #[test]
    fn resize_no_copy_no_overallocate() {
        check(super::resize_no_copy_no_overallocate, |n| n, false, true);
    }

    #[test]
    fn resize_no_copy_may_overallocate() {
        check(super::resize_no_copy_may_overallocate, pow2_cap, false, false);
    }

    #[test]
    fn resize_with_copy_no_overallocate() {
        check(super::resize_with_copy_no_overallocate, |n| n, true, true);
    }

    #[test]
    fn resize_with_copy_may_overallocate() {
        check(super::resize_with_copy_may_overallocate, pow2_cap, true, false);
    }

    #[test]
    fn to_unsafe_string() {
        let s = "str";
        assert_eq!(to_unsafe_bytes(s), b"str");
        assert_eq!(super::to_unsafe_string(b"str"), s);
    }
}
