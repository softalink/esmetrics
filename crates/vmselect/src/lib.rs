//! Port of `app/vmselect` of the cluster version: the node which executes queries over the data of all the `vmstorage` nodes.
//!
//! `vm_storage`, `vm_promql` and `vm_graphite` are the packages of the cluster version here. The files of `vm-app-select` which are equal in
//! both versions are compiled with them. `product.rs`, `router/` and the most of `netstorage/` stand in for the files which differ.
mod clusternative;
pub mod netstorage;
mod node;
mod product;
mod reset_cache;
pub mod router;
mod tenants;

#[path = "../../vm-app-select/src/metric.rs"]
mod metric;
#[path = "../../vm-app-select/src/prometheus/mod.rs"]
pub mod prometheus;
#[path = "../../vm-app-select/src/stats.rs"]
pub mod stats;
#[path = "../../vm-app-select/src/vmalertproxy.rs"]
mod vmalertproxy;
#[path = "../../vm-app-select/src/vmui/mod.rs"]
mod vmui;

pub use clusternative::new_vmselect_server;
pub use node::run;
