//! Port of `app/vmstorage`: the storage of the single-node binary.
//!
//! [`init`] opens the storage and [`stop`] closes it. In between, [`storage`] gives access to it:
//! the insert layer writes through [`VMStorage::rows_inserter`] or [`VMStorage::write_rows`], the
//! select layer reads through the methods of [`VMStorage`], and the HTTP server passes requests to
//! [`request_handler`].
//!
//! The package `vmstorage` of the cluster version compiles the files `flags.rs`, `metrics.rs`, `open.rs`, `request_handler.rs`,
//! `time_format.rs` and `vmstorage/` too. There `vm_storage` is the storage with tenants, and the items of `product_flags.rs`
//! and `write.rs` differ.
mod flags;
mod lifecycle;
mod metrics;
mod open;
mod product_flags;
mod request_handler;
mod routes;
mod time_format;
pub mod vmstorage;
mod with_tenant_id;
mod write;

pub use flags::{data_path, rpc_disable_compression, vmselect_addr};
pub use lifecycle::{
    InitOptions, StartVmselectServer, StopVmselectServer, VmselectServerOptions, debug_flush, init, stop, storage,
};
pub use routes::request_handler;
/// The sample type of [`Inserter::add`].
pub use vm_storage::storage::Sample;
/// The error of writes.
pub use vm_storage::storage::ReadOnlyError;
pub use vmstorage::{
    BlockIterator, SearchGuard, StorageHold, VMStorage, calculate_max_unique_timeseries,
};
pub use with_tenant_id::{TenantBlockIterator, VMStorageWithTenantID};
pub use write::{Inserter, ResetCacheFn};
