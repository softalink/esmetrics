//! Port of `app/vmstorage` of the cluster version: the node which stores the data.
//!
//! `vm_storage` is the package `vm-storage-cluster` here, where every series belongs to a tenant. The files of `vm-app-storage` which are
//! equal in both versions are compiled with it. [`product_flags`], [`write`] and [`routes`] stand in for the files which differ.
mod api;
pub mod common;
mod node;
mod product_flags;
pub mod promremotewrite;
mod routes;
mod write;

#[path = "../../vm-app-storage/src/flags.rs"]
mod flags;
#[path = "../../vm-app-storage/src/metrics.rs"]
mod metrics;
#[path = "../../vm-app-storage/src/open.rs"]
mod open;
#[path = "../../vm-app-storage/src/request_handler.rs"]
mod request_handler;
#[path = "../../vm-app-storage/src/time_format.rs"]
mod time_format;
#[path = "../../vm-app-storage/src/vmstorage/mod.rs"]
pub mod vmstorage;

pub use api::VmselectApi;
pub use node::run;
