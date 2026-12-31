//! The texts of Go's errors for corrupted blocks: the cause comes before the hex dump.
use super::super::*;

fn error_of(mt: MarshalType, src: &[u8]) -> String {
    format!("{:#}", unmarshal_values(&mut vec![], src, mt, 0, 4).unwrap_err())
}

#[test]
fn corrupted_block_errors() {
    // A valid zstd frame which holds too few varints.
    let mut frame = vec![];
    compress_zstd_level(&mut frame, &[2], 1);
    let text = error_of(MarshalType::ZSTD_NEAREST_DELTA, &frame);
    let start = format!(
        "cannot unmarshal 4 values from len(src)={} bytes: cannot unmarshal nearest delta data after zstd decompression: \
         cannot unmarshal nearest delta from 1 bytes; src=02: ",
        frame.len()
    );
    let hex: String = frame.iter().map(|b| format!("{b:02X}")).collect();
    assert!(text.starts_with(&start) && text.ends_with(&format!("; src_zstd={hex}")), "{text}");
    let text = error_of(MarshalType::ZSTD_NEAREST_DELTA2, &frame);
    assert!(text.ends_with(&format!("; src_zstd={hex}")), "{text}");
    assert!(text.contains("after zstd decompression: cannot unmarshal nearest delta from"), "{text}");

    // Go: `cannot decompress zstd block with len=%d: %w; block data (hex): %X`.
    let err = format!("{:#}", decompress_zstd(&mut vec![], b"junk").unwrap_err());
    assert!(err.starts_with("cannot decompress zstd block with len=4: "), "{err}");
    assert!(err.ends_with("; block data (hex): 6A756E6B"), "{err}");
}
