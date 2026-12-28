//! `app/vmselect/graphite` and `app/vmselect/graphiteql` of the cluster version.
//!
//! All the modules except of `product.rs` are the files of `vm-graphite`. `vm_promql` is the package `vm-promql-cluster` here, so programs using
//! this crate mustn't link the packages `vm-promql` and `vm-graphite`.
#[path = "../../vm-graphite/src/graphite/mod.rs"]
pub mod graphite;
#[path = "../../vm-graphite/src/graphiteql/mod.rs"]
pub mod graphiteql;
mod product;
#[cfg(test)]
#[path = "../../vm-graphite/src/testdata.rs"]
mod testdata;
