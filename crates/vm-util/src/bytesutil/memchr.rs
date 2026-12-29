/// The position of the first `c` in `s`.
#[cfg(unix)]
#[inline]
pub fn memchr(c: u8, s: &[u8]) -> Option<usize> {
    // SAFETY: the pointer and length describe the live slice `s`.
    let p = unsafe { libc::memchr(s.as_ptr().cast(), i32::from(c), s.len()) };
    (!p.is_null()).then(|| p as usize - s.as_ptr() as usize)
}

/// The position of the last `c` in `s`.
#[cfg(unix)]
pub fn memrchr(c: u8, s: &[u8]) -> Option<usize> {
    // SAFETY: the pointer and length describe the live slice `s`.
    let p = unsafe { libc::memrchr(s.as_ptr().cast(), i32::from(c), s.len()) };
    (!p.is_null()).then(|| p as usize - s.as_ptr() as usize)
}

/// The C runtime of Windows has no `memrchr`, and its `memchr` doesn't use AVX2.
#[cfg(windows)]
pub use memchr::{memchr, memrchr};
