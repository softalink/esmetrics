//! A raw block of a single time-series rows, which is used for comparing search results in tests.
use super::tsid::Tsid;

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct RawBlock {
    pub(super) tsid: Tsid,
    pub(super) timestamps: Vec<i64>,
    pub(super) values: Vec<f64>,
}
