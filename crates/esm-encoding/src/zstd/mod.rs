//! `lib/encoding/zstd`: zstd frames compatible with both decoders used by Go VictoriaMetrics.
//!
//! Compression and decompression contexts are kept per thread, so one-shot calls do not allocate
//! as soon as `dst` has enough capacity.
use std::cell::RefCell;

use anyhow::{Context, Result, anyhow, bail};

mod ctx;
mod literal;
mod stream;

use ctx::{Cctx, Dctx, ZstdError};
pub(crate) use literal::compress_literals;
pub use stream::{Reader, Writer};

thread_local! {
    static CCTX: RefCell<Cctx> = RefCell::new(Cctx::new());
    static DCTX: RefCell<Dctx> = RefCell::new(Dctx::new());
    /// For frames without the content size. Its window limit is sticky, so [`DCTX`] isn't used.
    static STREAM_DCTX: RefCell<Dctx> = RefCell::new(Dctx::new());
}

/// Appends compressed `src` to `dst`. Nothing is appended for empty `src`.
pub fn compress_level(dst: &mut Vec<u8>, src: &[u8], level: i32) {
    if src.is_empty() {
        return;
    }
    dst.reserve(zstd_safe::compress_bound(src.len()));
    if let Err(err) = CCTX.with_borrow_mut(|cctx| cctx.compress(dst, src, level)) {
        esm_runtime::panicf!("BUG: unexpected error during zstd compression: {err}");
    }
}

/// Appends decompressed `src` to `dst`. On error `dst` keeps its original contents.
///
/// This function must be called only for the trusted `src`. Use [`decompress_limited`] otherwise.
pub fn decompress(dst: &mut Vec<u8>, src: &[u8]) -> Result<()> {
    decompress_limited(dst, src, 0)
}

/// Appends decompressed `src` to `dst`. On error `dst` keeps its original contents.
///
/// Returns an error if the decompressed size exceeds `max_data_size_bytes`; zero means there is no limit.
pub fn decompress_limited(dst: &mut Vec<u8>, src: &[u8], max_data_size_bytes: usize) -> Result<()> {
    if src.is_empty() {
        return Ok(());
    }
    let limit = max_data_size_bytes;
    let size = match zstd_safe::find_decompressed_size(src) {
        Ok(Some(size)) => size,
        Ok(None) => return decompress_unknown_size(dst, src, limit),
        Err(_) => bail!("cannot decompress invalid src"),
    };
    if limit > 0 && size > limit as u64 {
        bail!("decompressed source size: {size} exceeds limit: {limit}");
    }
    // The size comes from possibly corrupted input, so do not abort when it cannot be allocated.
    dst.try_reserve(usize::try_from(size)?)
        .with_context(|| format!("cannot allocate {size} bytes for decompressed data"))?;
    DCTX.with_borrow_mut(|dctx| dctx.decompress(dst, src)).map(drop).map_err(decompression_error)
}

fn decompression_error(err: ZstdError) -> anyhow::Error {
    anyhow!("decompression error: {err}")
}

/// Decompresses frames without the content size in the header, which are written by streaming compressors.
#[cold]
fn decompress_unknown_size(dst: &mut Vec<u8>, src: &[u8], limit: usize) -> Result<()> {
    let start = dst.len();
    let result = STREAM_DCTX.with_borrow_mut(|dctx| {
        // Drops the limit and any unfinished frame of the previous call.
        dctx.reset();
        if limit > 0 {
            dctx.set_max_window_size(limit).map_err(|err| anyhow!("cannot set window size limit={limit}: {err}"))?;
        }
        decompress_all_frames(dctx, dst, src, limit)
    });
    if result.is_err() {
        dst.truncate(start);
    }
    result
}

fn decompress_all_frames(dctx: &mut Dctx, dst: &mut Vec<u8>, src: &[u8], limit: usize) -> Result<()> {
    let start = dst.len();
    let mut pos = 0;
    loop {
        dst.reserve(zstd_safe::DCtx::out_size());
        let (prev_len, prev_pos) = (dst.len(), pos);
        let hint =
            dctx.decompress_stream(dst, src, &mut pos).map_err(|err| anyhow!("cannot decompress data: {err}"))?;
        let size = dst.len() - start;
        if limit > 0 && size > limit {
            bail!("decompressed data size: {size} exceeds limit: {limit}");
        }
        if pos == src.len() && hint == 0 {
            return Ok(());
        }
        if dst.len() == prev_len && pos == prev_pos {
            bail!("cannot decompress data: unexpected end of zstd stream");
        }
    }
}

#[cfg(test)]
mod tests;
