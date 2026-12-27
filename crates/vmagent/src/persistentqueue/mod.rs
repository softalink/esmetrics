//! `lib/persistentqueue`: a queue of blocks which prefers memory and falls back to files.
//!
//! The files are compatible with the ones of Go's vmagent.
mod fastqueue;
mod metainfo;
#[doc(hidden)]
pub mod queue;

pub use fastqueue::{FastQueue, OpenFastQueueOpts};
pub use queue::{DEFAULT_CHUNK_FILE_SIZE, MAX_BLOCK_SIZE};

#[doc(hidden)]
pub use metainfo::Metainfo;

#[cfg(test)]
mod tests;
