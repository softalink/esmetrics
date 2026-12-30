//! Reading blocks of the Prometheus TSDB.

// Copyright The Prometheus Authors
// Licensed under the Apache License, Version 2.0, see LICENSE.
// Translated from Go to Rust and modified.

mod block;
pub mod chunkenc;
mod chunks;
mod decbuf;
pub mod histogram;
mod index;
mod matcher;
mod querier;
mod tombstones;
mod ulid;

pub use block::{Block, open_blocks, sub_dirs};
pub use chunks::ChunkDecoder;
pub use matcher::RegexpMatcher;
pub use querier::Series;
pub use ulid::Ulid;

#[cfg(test)]
mod block_tests;
