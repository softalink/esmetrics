//! Port of `lib/backup` and `lib/snapshot`: making backups of snapshots and restoring them.
pub mod actions;
pub mod azremote;
mod checksum;
pub mod common;
mod context;
mod filepath;
pub mod fscommon;
pub mod fslocal;
pub mod fsnil;
pub mod fsremote;
pub mod gcsremote;
mod net;
pub mod s3remote;
pub mod snapshot;
#[cfg(test)]
mod testutil;

pub use checksum::crc32c;
pub use context::Context;
pub use filepath::{abs, base, clean, is_abs, join, rel};
