//! Port of `lib/vmselectapi`: the RPC server which lets a cluster `vmselect` query this storage.
//!
//! The package `vm-rpc` compiles these files for the cluster version, where `vm_storage` is the storage with tenants.
mod api;
mod conn;
mod context;
mod monitor;
mod requests;
mod rpc;
mod server;

pub use api::{Api, BlockIterator};
pub use context::{Context, ContextError};
pub use server::{Limits, Server};

#[cfg(test)]
mod tests;
