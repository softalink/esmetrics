//! Port of `app/vmstorage`: the storage of the single-node binary.
//!
//! [`init`] opens the storage and [`stop`] closes it. In between, [`storage`] gives access to it:
//! the insert layer writes through [`VMStorage::rows_inserter`] or [`VMStorage::write_rows`], the
//! select layer reads through the methods of [`VMStorage`], and the HTTP server passes requests to
//! [`request_handler`].
//!
//! The package `esstorage` of the cluster version compiles the files `flags.rs`, `metrics.rs`, `open.rs`, `request_handler.rs`,
//! `time_format.rs` and `esstorage/` too. There `esm_storage` is the storage with tenants, and the items of `product_flags.rs`
//! and `write.rs` differ.
pub mod esstorage;
mod flags;
mod lifecycle;
mod metrics;
mod open;
mod product_flags;
mod request_handler;
mod routes;
mod time_format;
mod with_tenant_id;
mod write;

/// The error of writes.
pub use esm_storage::storage::ReadOnlyError;
/// The sample type of [`Inserter::add`].
pub use esm_storage::storage::Sample;
pub use esstorage::{BlockIterator, SearchGuard, StorageHold, VMStorage, calculate_max_unique_timeseries};
pub use flags::{data_path, rpc_disable_compression, vmselect_addr};
pub use lifecycle::{
    InitOptions, StartVmselectServer, StopVmselectServer, VmselectServerOptions, debug_flush, init, stop, storage,
};
pub use routes::request_handler;
pub use with_tenant_id::{TenantBlockIterator, VMStorageWithTenantID};
pub use write::{Inserter, ResetCacheFn};
