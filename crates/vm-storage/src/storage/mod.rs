//! `lib/storage`: storage of time series samples.
//!
//! This is the data half: parts, blocks and partitions. The inverted index is plugged into
//! [`partition::Partition`] via [`partition::PartitionIndex`].
pub mod block;
pub mod block_header;
pub mod block_ref;
mod block_stream_merger;
pub mod block_stream_reader;
pub mod block_stream_writer;
pub mod dedup;
pub mod filenames;
mod heap;
pub mod index_key;
pub mod inmemory_part;
pub mod merge;
pub mod metaindex_row;
pub mod metric_name;
pub mod metricnamestats;
pub mod metricsmetadata;
pub mod part;
pub mod part_header;
mod part_search;
pub mod partition;
pub mod partition_search;
pub(crate) mod quote;
#[cfg(test)]
mod raw_block;
pub mod raw_row;
pub mod tag_filters;
pub mod time;
pub mod tsid;
