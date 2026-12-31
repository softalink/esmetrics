//! Go standard library behaviour, which results must match bit for bit.

pub(crate) mod math;
pub(crate) mod rand;
mod rand_tables;
pub(crate) mod sort;
pub(crate) mod strconv;
pub(crate) use esm_runtime::tz as time;
