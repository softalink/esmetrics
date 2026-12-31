//! `insert_ctx.go`: collecting the samples of a request and writing them to the storage.
use std::ops::Range;

use anyhow::{Result, anyhow};
use esm_http::auth::Token;
use esm_protocol::prompb::{Label, MetricMetadata};
use esm_storage::storage::metric_name::marshal_metric_name_raw;
use esm_storage::storage::{MetricRowRef, ReadOnlyError, metricsmetadata};
use esm_storage::tenant::Tenant;
use esm_storage::timeserieslimits;
use esm_util::httperror::ErrorWithStatusCode;

use super::rate_limiter::limiter;
use super::sort_labels::sort_labels_if_needed;
use super::tenant_labels::local_auth_token;
use crate::esstorage::VMStorage;

/// The collected samples are written once their names take this much.
const MAX_NAMES_SIZE: usize = 16 * 1024 * 1024;

struct Row {
    /// The place of the raw metric name in `InsertCtx::names`.
    name: Range<usize>,
    timestamp: i64,
    value: f64,
}

/// Collects the samples of a request.
///
/// Fill [`Self::labels`] with [`Self::add_label`], then call [`Self::try_prepare_labels`], [`Self::local_auth_token`] and
/// [`Self::write_series`]. [`Self::flush_bufs`] must be called at the end.
pub struct InsertCtx<'a> {
    vms: &'a VMStorage,
    /// The labels of the current series.
    pub labels: Vec<Label<'a>>,
    names: Vec<u8>,
    rows: Vec<Row>,
}

fn unavailable(what: &str, err: ReadOnlyError) -> anyhow::Error {
    ErrorWithStatusCode { err: anyhow!(err).context(format!("cannot store {what}")), status_code: 503 }.into()
}

impl<'a> InsertCtx<'a> {
    pub fn new(vms: &'a VMStorage) -> Self {
        Self { vms, labels: Vec::new(), names: Vec::new(), rows: Vec::new() }
    }

    /// Adds a label. Labels without values are skipped, since they have no sense. An empty name stands for `__name__`.
    pub fn add_label(&mut self, name: &'a [u8], value: &'a [u8]) {
        if !value.is_empty() {
            self.labels.push(Label::new(name, value));
        }
    }

    /// Checks the limits and sorts the labels. False means that the series must be skipped.
    pub fn try_prepare_labels(&mut self) -> bool {
        // The limits on the length are always set here, so the labels which pass them can be marshaled.
        let labels = self.labels.iter().map(|l| (l.name.as_ref(), l.value.as_ref()));
        if self.labels.is_empty() || timeserieslimits::is_exceeding(labels) {
            return false;
        }
        sort_labels_if_needed(&mut self.labels);
        true
    }

    /// Returns `at`, or the tenant from the labels `vm_account_id` and `vm_project_id` if it is `None`.
    ///
    /// These labels are removed then.
    pub fn local_auth_token(&mut self, at: Option<Token>) -> Token {
        local_auth_token(at, &mut self.labels)
    }

    /// Writes (timestamp, value) samples of the series with the current labels, which belongs to the tenant `at`.
    pub fn write_series(&mut self, at: Token, samples: impl IntoIterator<Item = (i64, f64)>) -> Result<()> {
        let tenant = Tenant { account_id: at.account_id, project_id: at.project_id };
        let mut name = None;
        for (timestamp, value) in samples {
            let name = name.get_or_insert_with(|| {
                let start = self.names.len();
                let labels = self.labels.iter().map(|l| (l.name.as_ref(), l.value.as_ref()));
                marshal_metric_name_raw(&mut self.names, tenant, labels);
                start..self.names.len()
            });
            self.rows.push(Row { name: name.clone(), timestamp, value });
        }
        // Go checks this after every sample. A request has a limited size, so this doesn't matter for the memory.
        if self.names.len() > MAX_NAMES_SIZE {
            self.flush_bufs()?;
        }
        Ok(())
    }

    /// Writes the collected samples to the storage. It fails if the storage is in read-only mode.
    pub fn flush_bufs(&mut self) -> Result<()> {
        if let Some(limiter) = limiter() {
            limiter.register(self.rows.len() as i64);
        }
        let row = |r: &Row| MetricRowRef {
            metric_name_raw: &self.names[r.name.clone()],
            timestamp: r.timestamp,
            value: r.value,
        };
        let rows: Vec<_> = self.rows.iter().map(row).collect();
        let result = self.vms.write_rows(&rows).map_err(|e| unavailable("metrics", e));
        self.rows.clear();
        self.names.clear();
        result
    }

    /// Writes metadata of the tenant `at`, or of the tenants in the metadata if it is `None`.
    pub fn write_metadata(&self, at: Option<Token>, mms: &[MetricMetadata<'_>]) -> Result<()> {
        if mms.is_empty() {
            return Ok(());
        }
        let rows: Vec<_> = mms
            .iter()
            .filter(|m| !timeserieslimits::is_metric_metadata_exceeding(&m.metric_family_name, &m.help, &m.unit))
            .map(|m| {
                let at = at.unwrap_or(Token { account_id: m.account_id, project_id: m.project_id });
                metricsmetadata::Row {
                    account_id: at.account_id,
                    project_id: at.project_id,
                    metric_family_name: m.metric_family_name.to_vec(),
                    help: m.help.to_vec(),
                    unit: m.unit.to_vec(),
                    metric_type: m.metric_type.0,
                }
            })
            .collect();
        self.vms.write_metadata(&rows).map_err(|e| unavailable("metrics metadata", e))
    }
}
