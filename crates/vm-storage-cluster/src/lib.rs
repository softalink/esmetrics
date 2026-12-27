//! `lib/storage` of the cluster version, where every series belongs to a tenant.
//!
//! All the modules except of [`tenant`] are the files of `vm-storage`. They are compiled twice, since the tenant is a part of
//! the most frequently copied structs, and must cost nothing in the single-node server.
#[path = "../../vm-storage/src/backupnames.rs"]
pub mod backupnames;
#[path = "../../vm-storage/src/parallel.rs"]
mod parallel;
#[path = "../../vm-storage/src/periodic.rs"]
mod periodic;
#[path = "../../vm-storage/src/snapshotutil.rs"]
pub mod snapshotutil;
#[path = "../../vm-storage/src/storage/mod.rs"]
pub mod storage;
pub mod tenant;
#[path = "../../vm-storage/src/timeserieslimits.rs"]
pub mod timeserieslimits;

#[cfg(test)]
mod cluster_tests;
#[cfg(test)]
extern crate self as vm_storage;
#[cfg(test)]
#[path = "../../vm-storage/src/go_rand.rs"]
mod go_rand;
#[cfg(test)]
#[path = "../../vm-storage/tests/testutil/mod.rs"]
mod testutil;
