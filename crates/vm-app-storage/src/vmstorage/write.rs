//! Ingestion: the `vminsertapi.API` side of [`VMStorage`] and the shared-prefix API.
use std::sync::Arc;

use vm_storage::storage::metric_name::marshal_metric_name_raw;
use vm_storage::storage::metricsmetadata;
use vm_storage::storage::{MetricRow, RowsInserter, Sample};

use super::{VMStorage, WgGuard};

/// Resets the response cache if needed before samples are added.
///
/// It gets the smallest timestamp of the samples being added and a function describing that
/// sample like Go's `MetricRow.String`, for the log message.
pub type ResetCacheFn = Arc<dyn Fn(i64, &dyn Fn() -> String) + Send + Sync>;

/// The error of writes to a storage without free disk space.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReadOnlyError;

impl std::fmt::Display for ReadOnlyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the storage is in read-only mode; check -storage.minFreeDiskSpaceBytes command-line flag value")
    }
}

impl std::error::Error for ReadOnlyError {}

/// Adds samples with shared labels, see [`RowsInserter`].
///
/// The samples are added for sure once it is dropped. Use one per request or chunk of a request.
pub struct Inserter<'a> {
    // Dropping the inserter flushes its rows, so it must go before the guard.
    ins: RowsInserter<'a>,
    vms: &'a VMStorage,
    _wg: WgGuard<'a>,
}

impl Inserter<'_> {
    /// Adds `samples` of the series with the given `labels`.
    ///
    /// `labels` is the result of [`marshal_metric_name_raw`] without the metric group, which is
    /// a field of every sample.
    pub fn add(&mut self, labels: &[u8], samples: &[Sample<'_>]) {
        let Some(oldest) = samples.iter().min_by_key(|s| s.timestamp) else { return };
        (self.vms.reset_cache_if_needed)(oldest.timestamp, &|| {
            let mut metric_name_raw = labels.to_vec();
            marshal_metric_name_raw(&mut metric_name_raw, [(&b"__name__"[..], oldest.metric_group)]);
            MetricRow { metric_name_raw, timestamp: oldest.timestamp, value: oldest.value }.to_string()
        });
        self.ins.add(labels, samples);
    }
}

impl VMStorage {
    /// Returns an inserter of samples, unless the storage is in read-only mode.
    ///
    /// The caller should limit the number of concurrent inserters to the number of CPU cores.
    pub fn rows_inserter(&self) -> Result<Inserter<'_>, ReadOnlyError> {
        let wg = self.enter();
        if self.s.is_read_only() {
            return Err(ReadOnlyError);
        }
        Ok(Inserter { ins: self.s.rows_inserter(self.precision_bits), vms: self, _wg: wg })
    }

    /// Writes the rows to the storage.
    ///
    /// The caller should limit the number of concurrent calls in order to limit memory usage.
    pub fn write_rows(&self, rows: &[MetricRow]) -> Result<(), ReadOnlyError> {
        let _wg = self.enter();
        if self.s.is_read_only() {
            return Err(ReadOnlyError);
        }
        if let Some(oldest) = rows.iter().min_by_key(|r| r.timestamp) {
            (self.reset_cache_if_needed)(oldest.timestamp, &|| oldest.to_string());
        }
        self.s.add_rows(rows, self.precision_bits);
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
