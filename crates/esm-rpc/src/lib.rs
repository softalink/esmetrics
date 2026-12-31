//! The RPC between the nodes of the cluster version: `lib/vminsertapi`, `lib/vmselectapi` and what they need.
//!
//! `esm_storage` is the package `esm-storage-cluster` here, so programs using this crate mustn't link the package `esm-storage`.
//! The server for `vmselect` is compiled from the files of `esm-app-select`, since the single-node server has it too.
pub mod consts;
pub mod esinsertapi;
#[path = "../../esm-app-select/src/esselectapi/mod.rs"]
pub mod esselectapi;
pub mod protoparser;
