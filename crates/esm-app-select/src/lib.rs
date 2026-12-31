//! Port of `app/vmselect`: the query APIs of the single-node binary.
//!
//! The binary calls [`init_secret_flags`] early, `esm_app_storage::init` with
//! [`start_vmselect_server`], then [`init`]. [`request_handler`] serves the HTTP
//! paths. After the HTTP servers have stopped it calls [`stop`] and `esm_app_storage::stop`.
//!
//! [`netstorage`] reads the series from `esm-app-storage` for the query engines, and
//! [`prometheus`] implements the HTTP handlers of the Prometheus querying API and of the export
//! APIs on top of it.
mod esmalertproxy;
mod esmui;
mod esselect_server;
pub mod esselectapi;
mod metric;
pub mod netstorage;
mod product;
pub mod prometheus;
mod router;
pub mod stats;

pub use esselect_server::start_vmselect_server;
pub use router::{init, init_secret_flags, request_handler, stop};
