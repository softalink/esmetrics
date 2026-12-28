//! `app/vmselect/promql` of the cluster version, where a query reads the data of one tenant or of several ones.
//!
//! All the modules except of [`product`] are the files of `vm-promql`. Programs using this crate mustn't link the package `vm-promql`.
#[path = "../../vm-promql/src/gocompat/mod.rs"]
mod gocompat;
pub mod product;
#[path = "../../vm-promql/src/promql/mod.rs"]
pub mod promql;
#[path = "../../vm-promql/src/querystats/mod.rs"]
pub mod querystats;
#[path = "../../vm-promql/src/searchutil/mod.rs"]
pub mod searchutil;
#[path = "../../vm-promql/src/storage.rs"]
pub mod storage;

#[cfg(test)]
mod cluster_tests;
#[cfg(test)]
#[path = "../../vm-promql/src/golden_ops_tests.rs"]
mod golden_ops_tests;
#[cfg(test)]
#[path = "../../vm-promql/src/golden_tests.rs"]
mod golden_tests;
