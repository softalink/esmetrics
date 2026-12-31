//! Writing of metric metadata (`insert_ctx.go`).
use anyhow::Result;
use esm_protocol::prompb::MetricMetadata;
use esm_protocol::protoparser::prometheus::Metadata;
use esm_storage::storage::metricsmetadata::Row;
use esm_storage::timeserieslimits;

use super::At;
use crate::netstorage::{BufRows, metadata_storage_nodes};

/// Distributes the rows among the nodes by the names of the metric families.
pub(crate) fn write_metadata_rows(rows: impl IntoIterator<Item = Row>) -> Result<()> {
    let snb = metadata_storage_nodes();
    let mut bufs: Vec<BufRows> = snb.sns.iter().map(|_| BufRows::default()).collect();
    for row in rows {
        let idx = snb.node_idx(&row.metric_family_name);
        bufs[idx].add_row(&snb, idx, |buf| row.marshal_to(buf))?;
    }
    snb.flush_bufs(&mut bufs)
}

/// Writes the metadata of a remote write or OpenTelemetry request. It belongs to the tenants in the metadata if `at` is `None`.
pub(crate) fn write_metadata(at: At, mms: &[MetricMetadata<'_>]) -> Result<()> {
    let is_accepted = |m: &&MetricMetadata<'_>| {
        !timeserieslimits::is_metric_metadata_exceeding(&m.metric_family_name, &m.help, &m.unit)
    };
    write_metadata_rows(mms.iter().filter(is_accepted).map(|m| {
        let (account_id, project_id) = at.map_or((m.account_id, m.project_id), |at| (at.account_id, at.project_id));
        Row {
            account_id,
            project_id,
            metric_family_name: m.metric_family_name.to_vec(),
            help: m.help.to_vec(),
            unit: m.unit.to_vec(),
            metric_type: m.metric_type.0,
        }
    }))
}

/// Writes the metadata of the Prometheus text format. It belongs to the tenant `0:0` if `at` is `None`.
pub(crate) fn write_prom_metadata(at: At, mms: &[Metadata<'_>]) -> Result<()> {
    let at = at.unwrap_or_default();
    let is_accepted = |m: &&Metadata<'_>| !timeserieslimits::is_prometheus_metadata_exceeding(m.metric, &m.help);
    write_metadata_rows(mms.iter().filter(is_accepted).map(|m| Row {
        account_id: at.account_id,
        project_id: at.project_id,
        metric_family_name: m.metric.to_vec(),
        help: m.help.to_vec(),
        metric_type: m.metric_type.0,
        ..Row::default()
    }))
}
