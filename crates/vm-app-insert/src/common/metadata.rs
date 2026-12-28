//! Writing of metric metadata (`insert_ctx.go`).
use anyhow::{Result, anyhow};
use vm_protocol::prompb::MetricMetadata;
use vm_protocol::protoparser::prometheus::Metadata;
use vm_storage::storage::metricsmetadata::Row;
use vm_storage::timeserieslimits;
use vm_util::httperror::ErrorWithStatusCode;

use super::At;

fn store(rows: &[Row], what: &str) -> Result<()> {
    vm_app_storage::storage()
        .write_metadata(rows)
        .map_err(|e| ErrorWithStatusCode { err: anyhow!("cannot store {what}: {e}"), status_code: 503 }.into())
}

/// Writes the metadata of a remote write or OpenTelemetry request.
pub fn write_metadata(_: At, mms: &[MetricMetadata<'_>]) -> Result<()> {
    if mms.is_empty() {
        return Ok(());
    }
    let rows: Vec<Row> = mms
        .iter()
        .filter(|m| !timeserieslimits::is_metric_metadata_exceeding(&m.metric_family_name, &m.help, &m.unit))
        .map(|m| Row {
            metric_family_name: m.metric_family_name.to_vec(),
            help: m.help.to_vec(),
            unit: m.unit.to_vec(),
            metric_type: m.metric_type.0,
            ..Row::default()
        })
        .collect();
    store(&rows, "metrics metadata")
}

/// Writes the metadata of the Prometheus text format.
pub fn write_prom_metadata(_: At, mms: &[Metadata<'_>]) -> Result<()> {
    if mms.is_empty() {
        return Ok(());
    }
    let rows: Vec<Row> = mms
        .iter()
        .filter(|m| !timeserieslimits::is_prometheus_metadata_exceeding(m.metric, &m.help))
        .map(|m| Row {
            metric_family_name: m.metric.to_vec(),
            help: m.help.to_vec(),
            metric_type: m.metric_type.0,
            ..Row::default()
        })
        .collect();
    store(&rows, "prometheus metrics metadata")
}
