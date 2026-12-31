//! `lib/vminsertapi`: the RPC used by `vminsert` for sending rows to `vmstorage`.
mod client;
mod server;

use anyhow::Result;
use esm_storage::storage::MetricRowRef;
use esm_storage::storage::metricsmetadata;

pub use client::{RpcNotSupportedError, send_rpc_request_to_conn, send_to_conn};
pub use server::{RequestCtx, Server};

/// The maximum size of an error message sent to the client.
const MAX_ERROR_MESSAGE_SIZE: usize = 64 * 1024;

/// An RPC call from `vminsert` to `vmstorage`.
#[derive(Clone, Copy, Debug)]
pub struct RpcCall {
    pub name: &'static str,
    pub versioned_name: &'static str,
}

pub const METRIC_ROWS_RPC_CALL: RpcCall = RpcCall { name: "metric_rows", versioned_name: "writeRows_v1" };
pub const METRIC_METADATA_RPC_CALL: RpcCall =
    RpcCall { name: "metricmetadata_rows", versioned_name: "writeMetadata_v1" };

/// The API served to `vminsert`. The names of the rows start with their tenants.
///
/// The error of a storage in read-only mode must be `ReadOnlyError`.
pub trait Api: Send + Sync {
    fn write_rows(&self, rows: &[MetricRowRef<'_>]) -> Result<()>;
    fn write_metadata(&self, rows: &[metricsmetadata::Row]) -> Result<()>;
    fn is_read_only(&self) -> bool;
}

#[cfg(test)]
mod tests;
