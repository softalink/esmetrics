//! `lib/protoparser/protoparserutil`: helpers shared by the protocol parsers.
mod compress_reader;
mod extra_labels;
mod lines_reader;
mod request;
mod stream;
mod unmarshal_work;

pub use compress_reader::{get_uncompressed_reader, read_uncompressed_data};
pub use extra_labels::get_extra_labels;
pub use lines_reader::{ReadLinesError, read_lines_block, read_lines_block_ext};
pub use request::{get_timestamp, handle_vm_proto_server_handshake, parse_request_uri};
pub use stream::{BlockProcessor, Recycle, StreamContext, StreamMetrics, VecPool, run_blocks};
pub use unmarshal_work::{schedule_unmarshal_work, start_unmarshal_workers, stop_unmarshal_workers};
