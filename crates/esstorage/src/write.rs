//! Ingestion: the methods of [`VMStorage`] which write to the storage.
use std::sync::Arc;

use esm_storage::storage::{MetricRowRef, ReadOnlyError, Storage, metricsmetadata};

use crate::esstorage::{VMStorage, precision_bits};

/// How rows are written.
pub(crate) struct WriteOptions {
    precision_bits: u8,
}

impl WriteOptions {
    #[cfg(test)]
    pub(crate) fn for_tests() -> Self {
        Self { precision_bits: 64 }
    }
}

impl VMStorage {
    /// Creates an instance owning `s`.
    pub fn new(s: Arc<Storage>, vmselect_max_concurrent_requests: isize) -> Self {
        let options = WriteOptions { precision_bits: precision_bits() };
        Self::with_write_options(s, vmselect_max_concurrent_requests, options)
    }

    /// Writes the rows to the storage. Their names start with the tenants.
    ///
    /// The caller should limit the number of concurrent calls in order to limit memory usage.
    pub fn write_rows(&self, rows: &[MetricRowRef<'_>]) -> Result<(), ReadOnlyError> {
        let _wg = self.enter();
        if self.s.is_read_only() {
            return Err(ReadOnlyError);
        }
        self.s.add_row_refs(rows, self.write_options.precision_bits);
        Ok(())
    }

    /// Writes metrics metadata to the storage.
    pub fn write_metadata(&self, rows: &[metricsmetadata::Row]) -> Result<(), ReadOnlyError> {
        let _wg = self.enter();
        if self.s.is_read_only() {
            return Err(ReadOnlyError);
        }
        self.s.add_metadata_rows(rows);
        Ok(())
    }
}
