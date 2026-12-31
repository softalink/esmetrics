//! `app/vmselect/graphite` and `app/vmselect/graphiteql` of the cluster version.
//!
//! All the modules except of `product.rs` are the files of `esm-graphite`. `esm_promql` is the package `esm-promql-cluster` here, so programs using
//! this crate mustn't link the packages `esm-promql` and `esm-graphite`.
#[path = "../../esm-graphite/src/graphite/mod.rs"]
pub mod graphite;
#[path = "../../esm-graphite/src/graphiteql/mod.rs"]
pub mod graphiteql;
mod product;
#[cfg(test)]
#[path = "../../esm-graphite/src/testdata.rs"]
mod testdata;
