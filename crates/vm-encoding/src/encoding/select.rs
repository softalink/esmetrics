//! TEMPORARY prototype: always literal-only or always the Go level.
use super::compress::count_compressed_block;
use crate::zstd;

pub(super) fn compress_varints(dst: &mut Vec<u8>, varints: &[u8], level: i32) -> bool {
    let start = dst.len();
    if std::env::var("LIT").is_ok() {
        zstd::compress_literals(dst, varints);
    } else {
        zstd::compress_level(dst, varints, level);
    }
    let size = dst.len() - start;
    count_compressed_block(varints.len(), size);
    if size as f64 > 0.9 * varints.len() as f64 {
        dst.truncate(start);
        return false;
    }
    true
}
