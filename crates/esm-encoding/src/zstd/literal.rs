//! Zstd frames that contain only Huffman-coded literals.
use std::cell::RefCell;

use zstd_sys::{ZSTD_ParamSwitch_e, ZSTD_Sequence, ZSTD_SequenceFormat_e, ZSTD_cParameter, ZSTD_strategy};

use super::ctx::Cctx;

/// Bigger inputs do not fit a single zstd block.
const MAX_BLOCK_SIZE: usize = zstd_sys::ZSTD_BLOCKSIZE_MAX as usize;

thread_local! {
    // Parameters are sticky, so this context cannot be shared with regular compression.
    static CCTX: RefCell<Cctx> = RefCell::new(new_cctx());
}

fn new_cctx() -> Cctx {
    let mut cctx = Cctx::new();
    cctx.set_parameter(ZSTD_cParameter::ZSTD_c_compressionLevel, 1);
    cctx.set_parameter(ZSTD_cParameter::ZSTD_c_strategy, ZSTD_strategy::ZSTD_fast as i32);
    // There is no match finding, so use the smallest hash table: zstd clears it for every frame.
    cctx.set_parameter(ZSTD_cParameter::ZSTD_c_hashLog, zstd_sys::ZSTD_HASHLOG_MIN as i32);
    // ZSTD_c_blockDelimiters
    cctx.set_parameter(
        ZSTD_cParameter::ZSTD_c_experimentalParam11,
        ZSTD_SequenceFormat_e::ZSTD_sf_explicitBlockDelimiters as i32,
    );
    // ZSTD_c_literalCompressionMode
    cctx.set_parameter(ZSTD_cParameter::ZSTD_c_experimentalParam5, ZSTD_ParamSwitch_e::ZSTD_ps_enable as i32);
    cctx
}

/// Appends `src` compressed with Huffman coding only to `dst` and returns the frame size.
///
/// Returns `None` and leaves `dst` untouched if `src` doesn't fit a single zstd block.
pub(crate) fn compress_literals(dst: &mut Vec<u8>, src: &[u8]) -> Option<usize> {
    if src.is_empty() || src.len() > MAX_BLOCK_SIZE {
        return None;
    }
    dst.reserve(zstd_safe::compress_bound(src.len()));
    let block = ZSTD_Sequence { offset: 0, litLength: src.len() as u32, matchLength: 0, rep: 0 };
    match CCTX.with_borrow_mut(|cctx| cctx.compress_sequences(dst, &[block], src)) {
        Ok(size) => Some(size),
        Err(err) => esm_runtime::panicf!("BUG: unexpected error during zstd literals compression: {err}"),
    }
}
