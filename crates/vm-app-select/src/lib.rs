//! Port of `app/vmselect`: the query APIs of the single-node binary.
//!
//! The binary calls [`init_secret_flags`] early, `vm_app_storage::init` with
//! [`start_vmselect_server`], then [`init`]. [`request_handler`] serves the HTTP
//! paths. After the HTTP servers have stopped it calls [`stop`] and `vm_app_storage::stop`.
//!
//! [`netstorage`] reads the series from `vm-app-storage` for the query engines, and
//! [`prometheus`] implements the HTTP handlers of the Prometheus querying API and of the export
//! APIs on top of it.
mod metric;
pub mod netstorage;
mod product;
pub mod prometheus;
mod router;
pub mod stats;
mod vmalertproxy;
mod vmselect_server;
pub mod vmselectapi;
mod vmui;

pub use router::{init, init_secret_flags, request_handler, stop};
pub use vmselect_server::start_vmselect_server;
