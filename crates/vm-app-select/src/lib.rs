//! Port of `app/vmselect`: the query APIs of the single-node binary.
//!
//! [`netstorage`] reads the series from `vm-app-storage` for the query engines, and
//! [`prometheus`] implements the HTTP handlers of the Prometheus querying API and of the export
//! APIs on top of it.
mod metric;
pub mod netstorage;
pub mod prometheus;
pub mod vmselectapi;
