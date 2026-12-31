//! `lib/mergeset`: a set of sorted unique-ish byte strings with fast lookups by prefix.
//!
//! Items go to raw per-shard blocks, are sorted into in-memory parts about a second later, and are
//! then merged into bigger in-memory and file parts in the background.
mod background;
mod block_header;
mod block_stream_reader;
mod block_stream_writer;
mod encoding;
mod filenames;
mod heap;
mod inmemory_part;
mod merge;
mod metaindex_row;
mod part;
mod part_header;
mod part_search;
mod part_wrapper;
mod raw_items;
mod table;
mod table_search;

#[cfg(test)]
mod testutil;

pub use encoding::Item;
pub use merge::PrepareBlockCallback;
pub use part::{set_data_blocks_cache_size, set_data_blocks_sparse_cache_size, set_index_blocks_cache_size};
pub use table::{FlushCallback, Table, TableMetrics};
pub use table_search::TableSearch;
