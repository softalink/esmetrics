//! The insertion of remote write messages, shared by the protocols which produce them.
use anyhow::{Context, Result};
use vm_protocol::prommetadata;
use vm_protocol::prompb::{Label, WriteRequest};

use crate::common::{InsertCtx, ProtocolMetrics, write_metadata};
use crate::relabel::Relabeler;

pub(crate) fn insert_write_request(
    metrics: &ProtocolMetrics,
    wr: &WriteRequest<'_>,
    extra_labels: &[Label<'_>],
) -> Result<()> {
    let vms = vm_app_storage::storage();
    let relabel = Relabeler::load();
    let mut ctx = InsertCtx::new(&vms, &relabel);
    let has_relabeling = relabel.has_relabeling();
    let mut rows_total = 0;
    for ts in wr.timeseries() {
        rows_total += ts.samples.len();
        ctx.labels.clear();
        for label in ts.labels {
            ctx.add_label(&label.name, &label.value);
        }
        for label in extra_labels {
            ctx.add_label(&label.name, &label.value);
        }
        if !ctx.try_prepare_labels(has_relabeling) {
            continue;
        }
        ctx.write_series(ts.samples.iter().map(|s| (s.timestamp, s.value)))?;
    }
    metrics.add_rows(rows_total);
    ctx.finish().context("cannot flush metric bufs")?;
    if prommetadata::is_enabled() {
        write_metadata(&wr.metadata)?;
        metrics.add_metadata(wr.metadata.len());
    }
    Ok(())
}
