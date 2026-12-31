//! `lib/storage`: storage of time series samples.
//!
//! [`Storage`] is the entry point. It consists of a [`table::Table`] with partitions, caches and background tasks.
//! Samples are stored in parts, blocks and partitions. The inverted index from [`index_db`] is plugged into
//! [`partition::Partition`] via [`partition::PartitionIndex`].
pub mod block;
pub mod block_header;
pub mod block_ref;
mod block_stream_merger;
pub mod block_stream_reader;
pub mod block_stream_writer;
pub mod date_metric_id_cache;
pub mod dedup;
pub mod filenames;
mod heap;
pub mod index_db;
pub mod index_db_legacy;
pub mod index_key;
pub mod inmemory_part;
pub mod merge;
pub mod metaindex_row;
pub mod metric_id_cache;
pub mod metric_name;
pub mod metric_name_search;
mod metric_row;
pub mod metricnamestats;
pub mod metricsmetadata;
pub mod native_block;
pub mod part;
pub mod part_header;
mod part_search;
pub mod partition;
pub mod partition_search;
pub(crate) mod quote;
#[cfg(test)]
mod raw_block;
pub mod raw_row;
mod recent;
mod rotating_cache;
mod search;
mod search_query;
pub mod table;
mod table_search;
pub mod tag_filters;
pub mod time;
pub mod tsdb;
pub mod tsid;
mod tsid_cache;

pub use metric_row::{MetricRow, MetricRowRef, marshal_metric_row, unmarshal_metric_rows};
pub use search::Search;
pub use search_query::{MetricBlock, SearchQuery, SearchTagFilter, TenantToken};
pub use tsdb::{Metrics, OpenOptions, ReadOnlyError, RowsInserter, Sample, Storage};
