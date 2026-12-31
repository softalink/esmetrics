//! Zstd compression with `vm_zstd_block_*` metrics.
use anyhow::{Context, Result, anyhow};
use esm_runtime::counter;

use super::varint::Hex;
use crate::zstd;

counter!(COMPRESS_CALLS, "vm_zstd_block_compress_calls_total");
counter!(DECOMPRESS_CALLS, "vm_zstd_block_decompress_calls_total");
counter!(ORIGINAL_BYTES, "vm_zstd_block_original_bytes_total");
counter!(COMPRESSED_BYTES, "vm_zstd_block_compressed_bytes_total");

/// Appends compressed `src` to `dst`.
pub fn compress_zstd_level(dst: &mut Vec<u8>, src: &[u8], compress_level: i32) {
    let start = dst.len();
    zstd::compress_level(dst, src, compress_level);
    count_compressed_block(src.len(), dst.len() - start);
}

pub(super) fn count_compressed_block(original_size: usize, compressed_size: usize) {
    COMPRESS_CALLS.inc();
    ORIGINAL_BYTES.add(original_size as u64);
    COMPRESSED_BYTES.add(compressed_size as u64);
}

/// Appends decompressed `src` to `dst`. On error `dst` keeps its original contents.
///
/// This function must be called only for the trusted `src`. Use [`decompress_zstd_limited`] otherwise.
pub fn decompress_zstd(dst: &mut Vec<u8>, src: &[u8]) -> Result<()> {
    DECOMPRESS_CALLS.inc();
    zstd::decompress(dst, src).map_err(|err| {
        anyhow!("cannot decompress zstd block with len={}: {err:#}; block data (hex): {:X}", src.len(), Hex(src))
    })
}

/// Appends decompressed `src` to `dst`. On error `dst` keeps its original contents.
///
/// Returns an error if the decompressed result exceeds `max_data_size_bytes`; zero means there is no limit.
pub fn decompress_zstd_limited(dst: &mut Vec<u8>, src: &[u8], max_data_size_bytes: usize) -> Result<()> {
    DECOMPRESS_CALLS.inc();
    zstd::decompress_limited(dst, src, max_data_size_bytes).with_context(|| {
        format!("cannot decompress zstd block with len={} and maxDataSizeBytes={max_data_size_bytes}", src.len())
    })
}

/// Checks if `data` starts with the zstd magic number.
pub fn is_zstd(data: &[u8]) -> bool {
    data.starts_with(&0xFD2F_B528_u32.to_le_bytes())
}
