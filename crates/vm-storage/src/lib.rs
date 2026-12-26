//! Port of `lib/storage` and its subpackages.
pub mod backupnames;
mod periodic;
pub mod snapshotutil;
pub mod storage;
pub mod timeserieslimits;

#[cfg(test)]
mod go_rand;
