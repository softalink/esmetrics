//! The parts of `app/vminsert/netstorage` used by all the handlers. They have the same interface as `common` of `esm-app-insert`.
mod insert_ctx;
#[path = "../../../esm-app-insert/src/common/insert_rows.rs"]
mod insert_rows;
mod metadata;
mod metrics;
#[path = "../../../esm-app-insert/src/common/sort_labels.rs"]
mod sort_labels;
#[path = "../../../esstorage/src/common/tenant_labels.rs"]
mod tenant_labels;

pub(crate) use esm_storage::storage::Sample;
pub(crate) use insert_ctx::{At, InsertCtx, Target};
pub(crate) use insert_rows::insert_rows;
pub(crate) use metadata::{write_metadata, write_metadata_rows, write_prom_metadata};
pub(crate) use metrics::{ProtocolMetrics, protocol_metrics};
pub(crate) use sort_labels::sort_labels_if_needed;

/// Empties `v` and returns it for elements of another lifetime, keeping the allocation.
pub(crate) fn recycle_vec<T, U>(mut v: Vec<T>) -> Vec<U> {
    v.clear();
    // Collecting in place reuses the buffer, since T and U have the same layout.
    v.into_iter().map(|_| unreachable!("the vector is empty")).collect()
}
