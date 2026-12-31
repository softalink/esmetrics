//! Port of `app/vmselect/promql` and the query helpers it needs.
//!
//! The package `esm-promql-cluster` compiles the files of this crate for the cluster version, see [`product`].

pub mod cache_reset;
mod gocompat;
#[cfg(test)]
mod golden_ops_tests;
#[cfg(test)]
mod golden_tests;
pub mod product;
pub mod promql;
pub mod querystats;
pub mod searchutil;
pub mod storage;
