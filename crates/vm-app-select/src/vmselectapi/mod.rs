//! Port of `lib/vmselectapi`: the RPC server which lets a cluster `vmselect` query this storage.
mod api;
mod conn;
mod context;
mod requests;
mod rpc;
mod server;
mod storage;

pub use api::{Api, BlockIterator};
pub use context::{Context, ContextError};
pub use server::{Limits, Server};
pub use storage::start_vmselect_server;

#[cfg(test)]
mod tests;
