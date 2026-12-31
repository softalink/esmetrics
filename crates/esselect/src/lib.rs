//! Port of `app/vmselect` of the cluster version: the node which executes queries over the data of all the `vmstorage` nodes.
//!
//! `esm_storage`, `esm_promql` and `esm_graphite` are the packages of the cluster version here. The files of `esm-app-select` which are equal in
//! both versions are compiled with them. `product.rs`, `router/` and the most of `netstorage/` stand in for the files which differ.
mod clusternative;
pub mod netstorage;
mod node;
mod product;
mod reset_cache;
pub mod router;
mod tenants;

#[path = "../../esm-app-select/src/esmalertproxy.rs"]
mod esmalertproxy;
#[path = "../../esm-app-select/src/esmui/mod.rs"]
mod esmui;
#[path = "../../esm-app-select/src/metric.rs"]
mod metric;
#[path = "../../esm-app-select/src/prometheus/mod.rs"]
pub mod prometheus;
#[path = "../../esm-app-select/src/stats.rs"]
pub mod stats;

pub use clusternative::new_vmselect_server;
pub use node::run;
