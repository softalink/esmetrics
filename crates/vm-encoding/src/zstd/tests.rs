use super::ctx::DCTX_CREATED;
use std::io::{Read, Write};

use super::*;
use crate::go_rand::{Rand, unhex};

fn compressed(src: &[u8], level: i32) -> Vec<u8> {
    let mut dst = vec![];
    super::compress_level(&mut dst, src, level);
    dst
}

fn big_text() -> Vec<u8> {
    let mut s = String::new();
    while s.len() < 12 * 128 * 1024 {
        s += &format!("compress/decompress big data {}, ", s.len());
    }
    s.into_bytes()
}

fn random_bytes() -> Vec<u8> {
    let mut r = Rand::new(1);
    (0..64 * 1024).map(|_| r.int31n_pow2(256) as u8).collect()
}

#[test]
fn compress_level_empty() {
    assert!(compressed(&[], 5).is_empty());
}

#[test]
fn decomrpess_limited_ok() {
    let data = big_text();
    let cd = compressed(&data, 0);
    // decompressed size matches the limit; unlimited
    for limit in [data.len(), 0] {
        let mut got = vec![];
        decompress_limited(&mut got, &cd, limit).unwrap();
        assert_eq!(got, data);
    }
}

#[test]
fn decompress_limited_fail() {
    fn f(input: &[u8], limit: usize) {
        let mut dst = vec![1, 2];
        assert!(decompress_limited(&mut dst, input, limit).is_err(), "limit={limit}");
        assert_eq!(dst, [1, 2]);
    }
    // valid input bigger than limit
    f(&big_text(), 1024);
    // input with frame content bigger than actual payload
    f(&unhex("28b52ffd8400005ed0b209000030ecaf4412"), 512);
    // input with stream window size bigger than limit
    f(&unhex("28b52ffd04981900003030304e8da22b"), 80_000_000);
    // compressed input bigger than limit
    f(&compressed(&big_text(), 1), 1024);
}

#[test]
fn compress_decompress() {
    for b in [b"a".to_vec(), b"foobarbaz".to_vec(), random_bytes()] {
        let bc = compressed(&b, 5);
        let mut b_new = vec![];
        decompress(&mut b_new, &bc).unwrap();
        assert_eq!(b_new, b);

        let mut prefixed = vec![1, 2, 33];
        super::compress_level(&mut prefixed, &b, 5);
        assert_eq!(prefixed[..3], [1, 2, 33]);
        assert_eq!(prefixed[3..], bc);

        let mut prefixed = vec![1, 2, 33];
        decompress(&mut prefixed, &bc).unwrap();
        assert_eq!(prefixed[..3], [1, 2, 33]);
        assert_eq!(prefixed[3..], b);
    }
}

/// The inputs of `tools/zstd_cross_check`.
fn cross_inputs() -> [(&'static str, Vec<u8>); 5] {
    let mut r = Rand::new(1);
    let skewed = (0..8192).map(|_| r.int31n_pow2(8) as u8).collect();
    [
        ("a", b"a".to_vec()),
        ("foobarbaz", b"foobarbaz".to_vec()),
        ("repeated", b"foobarbaz".repeat(200)),
        ("skewed", skewed),
        ("random", random_bytes()),
    ]
}

fn cross_frame_path(kind: &str, name: &str) -> std::path::PathBuf {
    format!("{}/testdata/zstd/{kind}-{name}.zst", env!("CARGO_MANIFEST_DIR")).into()
}

/// Go also decompresses the frames of its pure Go encoder with the C library.
#[test]
fn decompresses_frames_of_pure_go_encoder() {
    for (name, want) in cross_inputs() {
        let mut got = vec![];
        decompress(&mut got, &std::fs::read(cross_frame_path("pure", name)).unwrap()).unwrap();
        assert!(got == want, "{name}");
    }
}

/// The stored frames are known to be readable by both Go decoders, see `tools/zstd_cross_check/run.sh`. It also updates
/// them, which is needed if another version of the C library compresses differently.
#[test]
fn frames_are_the_ones_checked_with_go() {
    for (name, data) in cross_inputs() {
        let mut literals = vec![];
        compress_literals(&mut literals, &data).unwrap();
        for (kind, frame) in [("rust-level5", compressed(&data, 5)), ("rust-literals", literals)] {
            let path = cross_frame_path(kind, name);
            if std::env::var_os("UPDATE_ZSTD_FRAMES").is_some() {
                std::fs::write(&path, &frame).unwrap();
            }
            assert!(std::fs::read(&path).unwrap() == frame, "{kind} {name}: run tools/zstd_cross_check/run.sh");
        }
    }
}

#[test]
fn literal_frames_roundtrip() {
    for b in [vec![7u8; 1], b"foobarbaz".repeat(20), random_bytes(), vec![0; 128 * 1024]] {
        let mut frame = vec![9];
        let size = compress_literals(&mut frame, &b).unwrap();
        assert_eq!(size, frame.len() - 1);
        let mut got = vec![];
        decompress(&mut got, &frame[1..]).unwrap();
        assert_eq!(got, b);
    }
    assert!(compress_literals(&mut vec![], &[]).is_none());
    assert!(compress_literals(&mut vec![], &vec![0; 128 * 1024 + 1]).is_none());
}

#[test]
fn stream_roundtrip_with_flush() {
    let data = big_text();
    let mut w = Writer::new(vec![], 3).unwrap();
    for chunk in data.chunks(100_000) {
        w.write_all(chunk).unwrap();
        w.flush().unwrap();
    }
    let stream = w.finish().unwrap();

    let mut got = vec![];
    let mut r = Reader::new(&stream[..]);
    r.read_to_end(&mut got).unwrap();
    assert_eq!(got, data);

    // The reader may be reused, and small reads see the same data.
    r.reset(&stream[..]).unwrap();
    let (mut small, mut chunk) = (vec![], [0; 7]);
    while let n @ 1.. = r.read(&mut chunk).unwrap() {
        small.extend_from_slice(&chunk[..n]);
    }
    assert_eq!(small, data);

    // Streams have no content size in the header, so they take the slow path in one-shot decompression.
    let mut got = vec![];
    decompress(&mut got, &stream).unwrap();
    assert_eq!(got, data);
    assert!(decompress_limited(&mut vec![], &stream, data.len() - 1).is_err());
    assert!(decompress(&mut vec![], &stream[..stream.len() - 10]).is_err());
}

#[test]
fn stream_reader_reports_garbage() {
    let mut got = vec![];
    assert!(Reader::new(&b"definitely not zstd"[..]).read_to_end(&mut got).is_err());
}

/// `tests/no_alloc.rs` doesn't see allocations made by the C code.
#[test]
fn compression_context_stops_growing() {
    let data = random_bytes();
    let mut dst = vec![];
    let mut run = || {
        for level in 1..=5 {
            for size in [200, 1000, 8192, 65_536] {
                dst.clear();
                super::compress_level(&mut dst, &data[..size], level);
            }
        }
        CCTX.with_borrow(Cctx::size)
    };
    let size = run();
    assert!((0..10).all(|_| run() == size));
}

/// Frames of streaming compressors lack the content size, and Go's decoders for them are cached.
#[test]
fn unknown_size_decompression_reuses_its_context() {
    let data = b"abcdefgh".repeat(1000);
    let mut frame = vec![];
    let mut writer = Writer::new(&mut frame, 1).unwrap();
    writer.write_all(&data).unwrap();
    writer.finish().unwrap();
    let run = |limit| {
        let mut got = vec![];
        decompress_limited(&mut got, &frame, limit).unwrap();
        assert_eq!(got, data);
    };
    run(0);
    let before = DCTX_CREATED.get();
    for _ in 0..3 {
        run(0);
        run(1 << 20);
        // The window limit of a previous call must not stick.
        run(0);
        assert!(decompress_limited(&mut vec![], &frame, 1000).is_err());
        run(0);
    }
    assert_eq!(DCTX_CREATED.get(), before);
}
