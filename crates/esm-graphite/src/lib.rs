//! Port of `app/vmselect/graphite` and `app/vmselect/graphiteql`.
//!
//! The package `esm-graphite-cluster` compiles the files of this crate for the cluster version, see `product.rs`.

pub mod graphite;
pub mod graphiteql;
mod product;
#[cfg(test)]
mod testdata;
