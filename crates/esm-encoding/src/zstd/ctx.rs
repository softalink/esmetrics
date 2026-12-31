//! Owned zstd contexts for one-shot calls that append to a `Vec`.
use std::ffi::c_int;
use std::ptr::NonNull;

use zstd_sys as sys;

/// Error code returned by zstd.
#[derive(Clone, Copy, Debug)]
pub(super) struct ZstdError(usize);

impl std::fmt::Display for ZstdError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(zstd_safe::get_error_name(self.0))
    }
}

fn check(code: usize) -> Result<usize, ZstdError> {
    // SAFETY: the function only inspects the code.
    if unsafe { sys::ZSTD_isError(code) } == 0 { Ok(code) } else { Err(ZstdError(code)) }
}

/// Lets `write` fill the spare capacity of `dst` and extends `dst` by the returned number of bytes.
///
/// # Safety
///
/// `write(ptr, capacity)` must write only to `capacity` bytes at `ptr` and must return either a zstd error code
/// or the number of initialized bytes at `ptr`.
unsafe fn append(dst: &mut Vec<u8>, write: impl FnOnce(*mut u8, usize) -> usize) -> Result<usize, ZstdError> {
    let spare = dst.spare_capacity_mut();
    let n = check(write(spare.as_mut_ptr().cast(), spare.len()))?;
    debug_assert!(n <= spare.len());
    // SAFETY: the caller guarantees that the first n <= capacity spare bytes are initialized.
    unsafe { dst.set_len(dst.len() + n) };
    Ok(n)
}

pub(super) struct Cctx(NonNull<sys::ZSTD_CCtx>);

impl Cctx {
    pub(super) fn new() -> Self {
        // SAFETY: there are no preconditions.
        match NonNull::new(unsafe { sys::ZSTD_createCCtx() }) {
            Some(ptr) => Self(ptr),
            None => esm_runtime::panicf!("FATAL: cannot allocate zstd compression context"),
        }
    }

    /// Returns the memory used by the context.
    #[cfg(test)]
    pub(super) fn size(&self) -> usize {
        // SAFETY: self.0 is a valid context.
        unsafe { sys::ZSTD_sizeof_CCtx(self.0.as_ptr()) }
    }

    /// Sets a sticky parameter, which is used by [`Self::compress_sequences`] and ignored by [`Self::compress`].
    pub(super) fn set_parameter(&mut self, param: sys::ZSTD_cParameter, value: c_int) {
        // SAFETY: self.0 is a valid context.
        if let Err(err) = check(unsafe { sys::ZSTD_CCtx_setParameter(self.0.as_ptr(), param, value) }) {
            esm_runtime::panicf!("BUG: cannot set zstd parameter: {err}");
        }
    }

    /// Appends the frame with compressed `src` to the spare capacity of `dst`.
    pub(super) fn compress(&mut self, dst: &mut Vec<u8>, src: &[u8], level: c_int) -> Result<usize, ZstdError> {
        // SAFETY: self.0 is a valid context; zstd respects the given sizes and returns the written size or an error.
        unsafe {
            append(dst, |ptr, cap| {
                sys::ZSTD_compressCCtx(self.0.as_ptr(), ptr.cast(), cap, src.as_ptr().cast(), src.len(), level)
            })
        }
    }

    /// Appends the frame that encodes `src` as the given `seqs` to the spare capacity of `dst`.
    pub(super) fn compress_sequences(
        &mut self,
        dst: &mut Vec<u8>,
        seqs: &[sys::ZSTD_Sequence],
        src: &[u8],
    ) -> Result<usize, ZstdError> {
        // SAFETY: self.0 is a valid context; zstd respects the given sizes and returns the written size or an error.
        // Callers pass sequences, whose lengths sum up to src.len().
        unsafe {
            append(dst, |ptr, cap| {
                sys::ZSTD_compressSequences(
                    self.0.as_ptr(),
                    ptr.cast(),
                    cap,
                    seqs.as_ptr(),
                    seqs.len(),
                    src.as_ptr().cast(),
                    src.len(),
                )
            })
        }
    }
}

impl Drop for Cctx {
    fn drop(&mut self) {
        // SAFETY: self.0 is a valid context, which isn't used after the drop.
        unsafe { sys::ZSTD_freeCCtx(self.0.as_ptr()) };
    }
}

#[cfg(test)]
thread_local! {
    /// The decompression contexts created on this thread.
    pub(super) static DCTX_CREATED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

pub(super) struct Dctx(NonNull<sys::ZSTD_DCtx>);

impl Dctx {
    pub(super) fn new() -> Self {
        #[cfg(test)]
        DCTX_CREATED.set(DCTX_CREATED.get() + 1);
        // SAFETY: there are no preconditions.
        match NonNull::new(unsafe { sys::ZSTD_createDCtx() }) {
            Some(ptr) => Self(ptr),
            None => esm_runtime::panicf!("FATAL: cannot allocate zstd decompression context"),
        }
    }

    /// Forgets the current frame and sets all the parameters back to their defaults.
    pub(super) fn reset(&mut self) {
        // SAFETY: self.0 is a valid context.
        let code = unsafe {
            sys::ZSTD_DCtx_reset(self.0.as_ptr(), sys::ZSTD_ResetDirective::ZSTD_reset_session_and_parameters)
        };
        if let Err(err) = check(code) {
            esm_runtime::panicf!("BUG: cannot reset zstd decompression context: {err}");
        }
    }

    pub(super) fn set_max_window_size(&mut self, size: usize) -> Result<(), ZstdError> {
        // SAFETY: self.0 is a valid context.
        check(unsafe { sys::ZSTD_DCtx_setMaxWindowSize(self.0.as_ptr(), size) }).map(drop)
    }

    /// Appends all the frames from `src` to the spare capacity of `dst`.
    pub(super) fn decompress(&mut self, dst: &mut Vec<u8>, src: &[u8]) -> Result<usize, ZstdError> {
        // SAFETY: self.0 is a valid context; zstd respects the given sizes and returns the written size or an error.
        unsafe {
            append(dst, |ptr, cap| {
                sys::ZSTD_decompressDCtx(self.0.as_ptr(), ptr.cast(), cap, src.as_ptr().cast(), src.len())
            })
        }
    }

    /// Decompresses a part of `src` starting at `*src_pos` to the spare capacity of `dst`.
    ///
    /// Returns zero when a frame is completely decoded and flushed.
    pub(super) fn decompress_stream(
        &mut self,
        dst: &mut Vec<u8>,
        src: &[u8],
        src_pos: &mut usize,
    ) -> Result<usize, ZstdError> {
        let mut input = sys::ZSTD_inBuffer { src: src.as_ptr().cast(), size: src.len(), pos: *src_pos };
        let mut hint = 0;
        // SAFETY: self.0 is a valid context; the buffers describe valid memory; `output.pos` bytes are initialized.
        unsafe {
            append(dst, |ptr, size| {
                let mut output = sys::ZSTD_outBuffer { dst: ptr.cast(), size, pos: 0 };
                hint = sys::ZSTD_decompressStream(self.0.as_ptr(), &mut output, &mut input);
                if sys::ZSTD_isError(hint) == 0 { output.pos } else { hint }
            })?;
        }
        *src_pos = input.pos;
        Ok(hint)
    }
}

impl Drop for Dctx {
    fn drop(&mut self) {
        // SAFETY: self.0 is a valid context, which isn't used after the drop.
        unsafe { sys::ZSTD_freeDCtx(self.0.as_ptr()) };
    }
}
