//! `lib/streamaggr`.
mod aggregator;
mod aggregators;
mod cleanup;
mod config;
mod dedup;
mod deduplicator;
mod duration;
mod flush;
mod flush_lag;
mod flusher;
mod label_cache;
mod merge;
mod outputs;
mod push;
mod sched;
mod values;

#[doc(hidden)]
pub mod synctest;
#[doc(hidden)]
pub mod testutil;

#[cfg(test)]
mod tests;

use std::sync::Arc;

use esm_protocol::prompb::TimeSeries;

pub use aggregators::{Aggregators, load_from_data, load_from_file};
pub use config::{Config, Options};
pub use deduplicator::Deduplicator;

/// Called by [`Aggregators`] and [`Deduplicator`] when they push their state to the storage.
pub type PushFunc = Arc<dyn Fn(&[TimeSeries<'_, '_>]) + Send + Sync>;
