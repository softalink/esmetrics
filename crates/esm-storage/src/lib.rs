//! Port of `lib/storage` and its subpackages.
mod parallel;
mod periodic;
pub mod storage;
pub mod tenant;
pub mod timeserieslimits;
pub use esm_util::{backupnames, snapshotutil};

#[cfg(test)]
extern crate self as esm_storage;
#[cfg(test)]
mod go_rand;
#[cfg(test)]
#[path = "../tests/testutil/mod.rs"]
mod testutil;
