//! Port of `app/vmselect/promql`.

pub mod active_queries;
pub mod aggr;
pub mod aggr_incremental;
pub mod binary_op;
pub mod errors;
mod eval;
pub mod eval_config;
pub mod exec;
pub mod memory_limiter;
pub mod parse_cache;
pub mod parser;
pub mod query_stats;
pub mod rollup;
pub mod rollup_result_cache;
pub mod rollup_result_merge;
pub mod series_source;
#[cfg(test)]
mod test_storage;
pub mod timeseries;
pub mod transform;

pub use errors::{CanceledError, InvalidParamError, UserReadableError};
pub use eval_config::{EvalConfig, adjust_start_end, is_cacheable_time_range, validate_max_points_per_series};
pub use exec::exec;
pub use query_stats::QueryStats;
pub use series_source::{QueryStorage, SearchQuery, Series, SeriesFn, SeriesSet};
pub use timeseries::Timeseries;
