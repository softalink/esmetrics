//! `app/vminsert/common`: what all the handlers share.
mod insert_ctx;
mod metadata;
mod metrics;
mod rate_limiter;
mod sort_labels;
mod streamaggr;
mod writer;

pub use insert_ctx::InsertCtx;
pub(crate) use insert_ctx::insert_rows;
pub use metadata::{write_metadata, write_prom_metadata};
pub(crate) use metrics::{ProtocolMetrics, protocol_metrics};
pub use rate_limiter::{start_ingestion_rate_limiter, stop_ingestion_rate_limiter};
pub use sort_labels::sort_labels_if_needed;
pub use streamaggr::{check_stream_aggr_config, init_stream_aggr, must_stop_stream_aggr};
pub(crate) use writer::Writer;

/// Empties `v` and returns it for elements of another lifetime, keeping the allocation.
pub(crate) fn recycle_vec<T, U>(mut v: Vec<T>) -> Vec<U> {
    v.clear();
    // Collecting in place reuses the buffer, since T and U have the same layout.
    v.into_iter().map(|_| unreachable!("the vector is empty")).collect()
}
