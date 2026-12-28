//! The LogsQL parser of VictoriaLogs' `lib/logstorage`, as far as vmalert uses it: a query is
//! parsed, validated and printed, but not executed.
//!
//! The parse tree holds what the checks of stats queries and the printed form of a query need.
//! Everything else is kept as the text which Go's `String` methods print.
mod display;
mod filter;
mod lexer;
mod numbers;
mod optimize;
mod parse_filter;
mod parse_time;
mod pattern;
mod pipe;
mod pipe_fields;
mod pipe_math;
mod pipe_sort;
mod pipe_stats;
mod pipe_text;
mod prefixfilter;
mod query;
mod quote;
mod stats_labels;
mod stream_filter;

#[cfg(test)]
mod tests;

pub use query::{Query, parse_query_at_timestamp, parse_stats_query};

/// Errors are the texts of Go, with the wrapped errors included.
pub type Result<T> = std::result::Result<T, String>;
