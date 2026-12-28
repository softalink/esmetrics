//! The RPC between the nodes of the cluster version: `lib/vminsertapi`, `lib/vmselectapi` and what they need.
//!
//! `vm_storage` is the package `vm-storage-cluster` here, so programs using this crate mustn't link the package `vm-storage`.
//! The server for `vmselect` is compiled from the files of `vm-app-select`, since the single-node server has it too.
pub mod consts;
pub mod protoparser;
pub mod vminsertapi;
#[path = "../../vm-app-select/src/vmselectapi/mod.rs"]
pub mod vmselectapi;
