//! `app/vmselect/promql` of the cluster version, where a query reads the data of one tenant or of several ones.
//!
//! All the modules except of [`product`] are the files of `esm-promql`. Programs using this crate mustn't link the package `esm-promql`.
#[path = "../../esm-promql/src/gocompat/mod.rs"]
mod gocompat;
pub mod product;
#[path = "../../esm-promql/src/promql/mod.rs"]
pub mod promql;
#[path = "../../esm-promql/src/querystats/mod.rs"]
pub mod querystats;
#[path = "../../esm-promql/src/searchutil/mod.rs"]
pub mod searchutil;
#[path = "../../esm-promql/src/storage.rs"]
pub mod storage;

#[cfg(test)]
mod cluster_tests;
#[cfg(test)]
#[path = "../../esm-promql/src/golden_ops_tests.rs"]
mod golden_ops_tests;
#[cfg(test)]
#[path = "../../esm-promql/src/golden_tests.rs"]
mod golden_tests;
