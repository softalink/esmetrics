//! Port of `app/vmstorage` of the cluster version: the node which stores the data.
//!
//! `esm_storage` is the package `esm-storage-cluster` here, where every series belongs to a tenant. The files of `esm-app-storage` which are
//! equal in both versions are compiled with it. [`product_flags`], [`write`] and [`routes`] stand in for the files which differ.
mod api;
pub mod common;
mod node;
mod product_flags;
pub mod promremotewrite;
mod routes;
mod write;

#[path = "../../esm-app-storage/src/esstorage/mod.rs"]
pub mod esstorage;
#[path = "../../esm-app-storage/src/flags.rs"]
mod flags;
#[path = "../../esm-app-storage/src/metrics.rs"]
mod metrics;
#[path = "../../esm-app-storage/src/open.rs"]
mod open;
#[path = "../../esm-app-storage/src/request_handler.rs"]
mod request_handler;
#[path = "../../esm-app-storage/src/time_format.rs"]
mod time_format;

pub use api::VmselectApi;
pub use node::run;
