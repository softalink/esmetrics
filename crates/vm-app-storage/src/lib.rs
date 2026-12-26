//! Port of `app/vmstorage`: the storage of the single-node binary.
//!
//! [`init`] opens the storage and [`stop`] closes it. In between, [`storage`] gives access to it:
//! the insert layer writes through [`VMStorage::rows_inserter`] or [`VMStorage::write_rows`], the
//! select layer reads through the methods of [`VMStorage`], and the HTTP server passes requests to
//! [`request_handler`].
mod flags;
mod lifecycle;
mod metrics;
mod request_handler;
mod time_format;
pub mod vmstorage;
mod with_tenant_id;

pub use flags::{data_path, rpc_disable_compression, vmselect_addr};
pub use lifecycle::{
    InitOptions, StartVmselectServer, StopVmselectServer, VmselectServerOptions, debug_flush, init, stop, storage,
};
pub use request_handler::request_handler;
/// The sample type of [`Inserter::add`].
pub use vm_storage::storage::Sample;
pub use vmstorage::{
    BlockIterator, Inserter, ReadOnlyError, ResetCacheFn, SearchGuard, StorageHold, VMStorage,
    calculate_max_unique_timeseries,
};
pub use with_tenant_id::VMStorageWithTenantID;
