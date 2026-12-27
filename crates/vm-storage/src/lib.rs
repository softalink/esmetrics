//! Port of `lib/storage` and its subpackages.
pub mod backupnames;
mod parallel;
mod periodic;
pub mod snapshotutil;
pub mod storage;
pub mod tenant;
pub mod timeserieslimits;

#[cfg(test)]
extern crate self as vm_storage;
#[cfg(test)]
mod go_rand;
#[cfg(test)]
#[path = "../tests/testutil/mod.rs"]
mod testutil;
