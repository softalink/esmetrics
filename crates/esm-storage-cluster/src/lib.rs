//! `lib/storage` of the cluster version, where every series belongs to a tenant.
//!
//! All the modules except of [`tenant`] are the files of `esm-storage`. They are compiled twice, since the tenant is a part of
//! the most frequently copied structs, and must cost nothing in the single-node server.
#[path = "../../esm-storage/src/parallel.rs"]
mod parallel;
#[path = "../../esm-storage/src/periodic.rs"]
mod periodic;
#[path = "../../esm-storage/src/storage/mod.rs"]
pub mod storage;
pub mod tenant;
#[path = "../../esm-storage/src/timeserieslimits.rs"]
pub mod timeserieslimits;
pub use esm_util::{backupnames, snapshotutil};

#[cfg(test)]
mod cluster_tests;
#[cfg(test)]
extern crate self as esm_storage;
#[cfg(test)]
#[path = "../../esm-storage/src/go_rand.rs"]
mod go_rand;
#[cfg(test)]
#[path = "../../esm-storage/tests/testutil/mod.rs"]
mod testutil;
