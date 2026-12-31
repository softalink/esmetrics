//! `lib/encoding`, `lib/decimal`, `lib/fastnum` and the zstd/snappy wrappers.
//!
//! Append-style functions mirror the Go API (`dst` is a `Vec` that is appended to); the `*_to` and slice-based
//! variants write into caller-supplied slices. Neither allocates once the caller's buffers have grown.
pub mod decimal;
pub mod encoding;
pub mod fastnum;
pub mod snappy;
pub mod zstd;

mod simd;

#[cfg(test)]
mod go_rand;
